//! Indice de una particion en disco: su clave de relleno, sus caches con nombre y sus entradas (sin
//! cuerpo). Se lee con los mismos limites que un mensaje del renderer.

use crate::engine::{CacheData, Entry, MAX_CACHES, MAX_ENTRIES, Part};
use crate::query::stored_vary;
use rsm_cache_wire::{MAX_NAME, Request, Response};
use rsm_idb::engine::OriginKey;
use rsm_idb::tlv::Item;

const TAG: &[u8] = b"rsm-cache-1";

fn b(s: &str) -> Item {
    Item::Bytes(s.as_bytes().to_vec())
}

fn num(n: u64) -> Item {
    Item::Num(n as f64)
}

fn text(i: &Item) -> Option<String> {
    match i {
        Item::Bytes(v) => String::from_utf8(v.clone()).ok(),
        _ => None,
    }
}

/// Indice de `part` (solo las caches con nombre).
pub fn encode(part: &OriginKey, p: &Part) -> Item {
    let caches = p
        .names
        .iter()
        .filter_map(|(name, id)| {
            let c = p.caches.get(id)?;
            let entries =
                c.entries.values().map(|e| Item::List(vec![e.req.to_item(), e.resp.to_item(), num(e.padding), num(e.body_id), num(e.body_len)])).collect();
            Some(Item::List(vec![num(*id), Item::Str(name.clone()), Item::List(entries)]))
        })
        .collect();
    Item::List(vec![Item::Bytes(TAG.to_vec()), b(&part.0), b(&part.1), Item::Bytes(p.pad_key.to_vec()), num(p.next), num(p.next_body), Item::List(caches)])
}

/// Particion que dice un indice.
pub fn partition_of(it: &Item) -> Option<OriginKey> {
    let l = it.list()?;
    if !matches!(l.first()?, Item::Bytes(t) if t == TAG) {
        return None;
    }
    Some((text(l.get(1)?)?, text(l.get(2)?)?))
}

/// Lee un indice. `None` si algo no cuadra (version, particion, limites, tipos).
pub fn decode(part: &OriginKey, it: &Item) -> Option<Part> {
    if partition_of(it).as_ref() != Some(part) {
        return None;
    }
    let l = it.list()?;
    let [_, _, _, key, next, next_body, caches] = l else { return None };
    let pad_key: [u8; 32] = match key {
        Item::Bytes(k) => k.as_slice().try_into().ok()?,
        _ => return None,
    };
    let mut p = Part::with_key(pad_key);
    p.next = next.uint()?;
    p.next_body = next_body.uint()?;
    let caches = caches.list()?;
    if caches.len() > MAX_CACHES {
        return None;
    }
    for c in caches {
        let [id, name, entries] = c.list()? else { return None };
        let id = id.uint()?;
        let name = name.as_str()?.to_vec();
        let entries = entries.list()?;
        if name.len() > MAX_NAME || entries.len() > MAX_ENTRIES || id >= p.next || p.caches.contains_key(&id) || p.names.iter().any(|(n, _)| *n == name) {
            return None;
        }
        let mut data = CacheData::named();
        for e in entries {
            let [rq, rs, pad, body_id, body_len] = e.list()? else { return None };
            let resp = Response::from_item(rs)?;
            let entry = Entry {
                req: Request::from_item(rq)?,
                vary: stored_vary(&resp),
                resp,
                padding: pad.uint()?.min(crate::PADDING_RANGE + crate::MAX_OPAQUE as u64),
                body_id: body_id.uint()?,
                body_len: body_len.uint()?.min(rsm_cache_wire::MAX_BODY as u64),
            };
            if entry.body_id >= p.next_body {
                return None;
            }
            p.usage += entry.size();
            data.insert(entry);
        }
        p.names.push((name, id));
        p.add(id, data);
    }
    Some(p)
}
