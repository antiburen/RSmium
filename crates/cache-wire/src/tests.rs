use super::*;

fn req(url: &str) -> Request {
    Request { url: url.into(), method: "GET".into(), headers: vec![("accept".into(), "text/html".into())] }
}

fn resp() -> Response {
    Response {
        kind: ResponseType::Basic,
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), "application/json".into()), ("vary".into(), "Accept".into())],
        url_list: vec!["https://a.example/x".into()],
        body: b"{\"a\":1}".to_vec(),
    }
}

fn round(c: Call) {
    let it = c.encode(7);
    let bytes = it.to_bytes();
    let back = Item::decode(&bytes).unwrap();
    assert_eq!(Call::decode(&back), Some((7, c)));
}

#[test]
fn peticiones_ida_y_vuelta() {
    let n: Vec<u16> = "mi cache \u{1F600}".encode_utf16().collect();
    round(Call::Open { name: n.clone() });
    round(Call::Has { name: n.clone() });
    round(Call::Delete { name: n.clone() });
    round(Call::Names);
    round(Call::Match {
        target: Target::Handle(3),
        query: Some(req("https://a.example/x?q")),
        options: Options { ignore_search: true, ..Default::default() },
        mode: Mode::All,
        skip: 5,
    });
    round(Call::Match { target: Target::Storage { cache_name: Some(n) }, query: None, options: Options::default(), mode: Mode::Keys, skip: 0 });
    round(Call::Match {
        target: Target::Storage { cache_name: None },
        query: Some(req("http://b.example/")),
        options: Options::default(),
        mode: Mode::First,
        skip: 0,
    });
    round(Call::Batch {
        handle: 1,
        ops: vec![
            BatchOp::Put(req("https://a.example/1"), resp()),
            BatchOp::Delete(req("https://a.example/2"), Options { ignore_vary: true, ..Default::default() }),
        ],
    });
    round(Call::Release { handle: 9 });
    round(Call::Gone);
    round(Call::Estimate);
}

/// El identificador se lee sin decodificar la llamada (la ventana reenvia las de sus workers);
/// las que no tienen respuesta dan 0.
#[test]
fn identificador_sin_decodificar() {
    let body = |c: Call, id: u32| c.encode(id).to_bytes();
    assert_eq!(peek_call_id(&body(Call::Names, 7)), Some(7));
    assert_eq!(peek_call_id(&body(Call::Estimate, u32::MAX)), Some(u32::MAX));
    assert_eq!(peek_call_id(&body(Call::Batch { handle: 1, ops: vec![BatchOp::Put(req("https://a.example/1"), resp())] }, 3)), Some(3));
    assert_eq!(peek_call_id(&body(Call::Release { handle: 2 }, 0)), Some(0));
    assert_eq!(peek_call_id(&body(Call::Gone, 5)), Some(0));
    let r = Reply { id: 42, outcome: Outcome::Bool(true) }.encode().to_bytes();
    assert_eq!(peek_reply_id(&r), Some(42));
    // Lo que no empieza como una llamada.
    for bad in [
        vec![],
        Item::Num(1.0).to_bytes(),
        Item::List(vec![Item::Num(1.0)]).to_bytes(),
        Item::List(vec![Item::Num(1.0), Item::Num(-1.0)]).to_bytes(),
        Item::List(vec![Item::Num(1.0), Item::Num(0.5)]).to_bytes(),
        Item::List(vec![Item::Num(1.0), Item::Str(vec![])]).to_bytes(),
    ] {
        assert_eq!(peek_call_id(&bad), None, "{bad:?}");
    }
}

#[test]
fn respuestas_ida_y_vuelta() {
    for o in [
        Outcome::Handle(4),
        Outcome::Bool(true),
        Outcome::Names(vec![vec![65], vec![]]),
        Outcome::Entries { entries: vec![(req("https://a.example/"), Some(resp())), (req("https://a.example/k"), None)], more: true },
        Outcome::Batch(vec![true, false]),
        Outcome::Failed(Failure::Quota),
        Outcome::Usage { idb: 0, cache: (1 << 53) },
    ] {
        let r = Reply { id: 11, outcome: o };
        assert_eq!(Reply::decode(&r.encode()), Some(r));
    }
}

#[test]
fn se_rechaza_lo_mal_formado() {
    let bad = |i: Item| assert!(Call::decode(&i).is_none(), "{i:?}");
    // Operacion desconocida, argumentos de mas o de menos.
    bad(Item::List(vec![Item::Num(99.0), Item::Num(1.0)]));
    bad(Item::List(vec![Item::Num(4.0), Item::Num(1.0), Item::Null]));
    bad(Item::List(vec![Item::Num(1.0), Item::Num(1.0)]));
    // Nombre demasiado largo.
    bad(Call::Open { name: vec![65; MAX_NAME + 1] }.encode(1));
    // URL que no es http(s), con espacios o demasiado larga; metodo vacio o con espacios.
    for u in ["ftp://a/", "javascript:x", "https://a b/", "https://a/\u{0}"] {
        bad(Call::Match { target: Target::Handle(1), query: Some(req(u)), options: Options::default(), mode: Mode::First, skip: 0 }.encode(1));
    }
    let long = format!("https://a.example/{}", "x".repeat(MAX_URL));
    bad(Call::Match { target: Target::Handle(1), query: Some(req(&long)), options: Options::default(), mode: Mode::First, skip: 0 }.encode(1));
    for m in ["", "G T"] {
        let mut r = req("https://a/");
        r.method = m.into();
        bad(Call::Match { target: Target::Handle(1), query: Some(r), options: Options::default(), mode: Mode::First, skip: 0 }.encode(1));
    }
    // Cabeceras: nombre en mayusculas, salto de linea, demasiadas.
    for h in [("Accept", "x"), ("accept", "a\r\nb"), ("", "x")] {
        let mut r = req("https://a/");
        r.headers = vec![(h.0.into(), h.1.into())];
        bad(Call::Match { target: Target::Handle(1), query: Some(r), options: Options::default(), mode: Mode::First, skip: 0 }.encode(1));
    }
    let mut r = req("https://a/");
    r.headers = (0..=MAX_HEADERS).map(|i| (format!("h{i}"), "v".into())).collect();
    bad(Call::Match { target: Target::Handle(1), query: Some(r), options: Options::default(), mode: Mode::First, skip: 0 }.encode(1));
    // Lote vacio o demasiado grande; estado fuera de rango; tipo de respuesta desconocido.
    bad(Call::Batch { handle: 1, ops: vec![] }.encode(1));
    bad(Call::Batch { handle: 1, ops: vec![BatchOp::Delete(req("https://a/"), Options::default()); MAX_BATCH + 1] }.encode(1));
    let mut p = resp();
    p.status = 1000;
    bad(Call::Batch { handle: 1, ops: vec![BatchOp::Put(req("https://a/"), p)] }.encode(1));
    let mut it = Call::Batch { handle: 1, ops: vec![BatchOp::Put(req("https://a/"), resp())] }.encode(1);
    if let Item::List(l) = &mut it
        && let Item::List(ops) = &mut l[3]
        && let Item::List(op) = &mut ops[0]
        && let Item::List(r) = &mut op[2]
    {
        r[0] = Item::Num(9.0);
    }
    bad(it);
}

#[test]
fn bytes_al_azar_sin_panico() {
    let mut x: u64 = 0x1234_5678;
    for _ in 0..20_000 {
        let n = (x % 64) as usize;
        let mut b = Vec::with_capacity(n);
        for _ in 0..n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            b.push(x as u8);
        }
        if let Some(it) = Item::decode(&b) {
            let _ = Call::decode(&it);
            let _ = Reply::decode(&it);
        }
    }
}

/// El tope de las cabeceras es del total, no de cada una.
#[test]
fn tope_de_todas_las_cabeceras() {
    let with = |second: usize| {
        let mut r = req("https://a.example/x");
        r.headers = vec![("a".into(), "v".repeat(MAX_HEADER_BYTES / 2)), ("b".into(), "v".repeat(second))];
        Request::from_item(&r.to_item())
    };
    // Los nombres tambien cuentan: dos bytes.
    assert!(with(MAX_HEADER_BYTES / 2 - 2).is_some());
    assert!(with(MAX_HEADER_BYTES / 2 - 1).is_none());
}

/// Un cuerpo mayor que [`MAX_BODY`] no se lee del mensaje.
#[test]
fn tope_del_cuerpo() {
    let mut r = resp();
    r.body = vec![0; MAX_BODY];
    assert!(Response::from_item(&r.to_item()).is_some());
    r.body.push(0);
    assert!(Response::from_item(&r.to_item()).is_none());
}
