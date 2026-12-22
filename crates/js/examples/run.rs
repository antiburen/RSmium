//! Ejecuta un script: `cargo run -p rsm-js --example run -- fichero.js [limite en ms]`
//! o `-e 'codigo'`. Publica `print(...)`.
#![forbid(unsafe_code)]

use rsm_js::{Limits, Runtime, Value};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (name, src, rest) = match args.as_slice() {
        [e, code, rest @ ..] if e == "-e" => ("-e".to_string(), code.clone(), rest),
        [file, rest @ ..] => match std::fs::read_to_string(file) {
            Ok(s) => (file.clone(), s, rest),
            Err(e) => {
                eprintln!("{file}: {e}");
                std::process::exit(2);
            }
        },
        [] => {
            eprintln!("uso: run <fichero.js | -e codigo> [limite en ms]");
            std::process::exit(2);
        }
    };
    let mut rt = Runtime::new(Limits::default());
    if let Some(ms) = rest.first().and_then(|s| s.parse().ok()) {
        rt.set_time_budget(Some(Duration::from_millis(ms)));
    }
    rt.register_function("print", 1, |rt, c| {
        let mut out = Vec::new();
        for &a in &c.args {
            out.push(rt.value_to_string(a).map_err(|e| e.value)?);
        }
        println!("{}", out.join(" "));
        Ok(Value::UNDEFINED)
    });
    let r = rt.eval(&src, &name).and_then(|v| rt.run_microtasks().map(|()| v));
    match r {
        Ok(v) if !v.is_undefined() => println!("{}", rt.value_to_string(v).unwrap_or_else(|e| e.to_string())),
        Ok(_) => {}
        Err(e) => {
            eprintln!("{e}\n{}", e.stack);
            std::process::exit(1);
        }
    }
}
