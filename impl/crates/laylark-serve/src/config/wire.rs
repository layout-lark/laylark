//! E.5 projection for the typed recording API. W15 validates the whole
//! document. Reuse the sidecar codec for individual strings and scalars
//! only: its container limit is 64 on both read and write.
use super::{Json, bad};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

// I-05 PendingConfig::decode with the default delivery limits. Depth is
// the number of open parents at each value, including empty containers.
const MAX_DEPTH: usize = 96;
const MAX_NODES: usize = 2_000_000;

// W15 diagnoses invalid number tokens in input order, before it sorts
// object keys. Keep this order separate from the map used to plan grants.
// Arrays of scalars need no extra storage, even at the node limit.
pub(super) enum Order {
    Leaf,
    Array(BTreeMap<usize, Order>),
    Object(Vec<(String, Order)>),
}

enum Parent {
    Array(Vec<Json>, BTreeMap<usize, Order>),
    Object(BTreeMap<String, Json>, Vec<(String, Order)>, String),
}

struct Reader<'a>(&'a str);

impl Reader<'_> {
    fn take(&mut self, token: char) -> bool {
        self.0 = self.0.trim_start_matches([' ', '\n', '\t', '\r']);
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            return true;
        }
        false
    }

    // Find the end of a quoted token. The scalar decoder handles escapes,
    // UTF-16 surrogate pairs and rejection of unescaped control characters.
    fn string(&mut self) -> Option<String> {
        let mut bytes = self.0.bytes().enumerate();
        if bytes.next()?.1 != b'"' {
            return None;
        }
        loop {
            let (i, byte) = bytes.next()?;
            match byte {
                b'\\' => {
                    bytes.next()?;
                }
                b'"' => {
                    let (token, rest) = self.0.split_at(i + 1);
                    self.0 = rest;
                    let Json::String(s) = Json::parse(token).ok()? else { return None };
                    return Some(s);
                }
                _ => {}
            }
        }
    }

    fn key(&mut self) -> Option<String> {
        self.0 = self.0.trim_start_matches([' ', '\n', '\t', '\r']);
        let key = self.string()?;
        self.take(':').then_some(key)
    }

    fn scalar(&mut self) -> Option<Json> {
        if self.0.starts_with('"') {
            return self.string().map(Json::String);
        }
        let end = self.0.find([',', ']', '}', ' ', '\n', '\r', '\t']).unwrap_or(self.0.len());
        let (token, rest) = self.0.split_at(end);
        self.0 = rest;
        // Keep number lexemes intact. W15 owns E.1 integer syntax and
        // diagnostic precedence, including rejection of -0 and exponents.
        Json::parse(token).ok()
    }
}

pub(super) fn parse(bytes: &[u8]) -> Option<(Json, Order)> {
    let mut input = Reader(std::str::from_utf8(bytes).ok()?);
    let mut stack = Vec::new();
    for _ in 0..MAX_NODES {
        if stack.len() > MAX_DEPTH {
            return None;
        }
        let mut value = if input.take('[') {
            if !input.take(']') {
                stack.push(Parent::Array(Vec::new(), BTreeMap::new()));
                continue;
            }
            Json::Array(Vec::new())
        } else if input.take('{') {
            if !input.take('}') {
                stack.push(Parent::Object(BTreeMap::new(), Vec::new(), input.key()?));
                continue;
            }
            Json::Object(BTreeMap::new())
        } else {
            input.scalar()?
        };
        let mut order = Order::Leaf;
        loop {
            match stack.pop() {
                None => {
                    return input
                        .0
                        .trim_matches([' ', '\n', '\t', '\r'])
                        .is_empty()
                        .then_some((value, order));
                }
                Some(Parent::Array(mut items, mut children)) => {
                    if !matches!(order, Order::Leaf) {
                        children.insert(items.len(), order);
                    }
                    items.push(value);
                    if input.take(']') {
                        value = Json::Array(items);
                        order =
                            if children.is_empty() { Order::Leaf } else { Order::Array(children) };
                    } else {
                        if !input.take(',') {
                            return None;
                        }
                        stack.push(Parent::Array(items, children));
                        break;
                    }
                }
                Some(Parent::Object(mut fields, mut members, key)) => {
                    // Never collapse duplicates before W15 sees the original.
                    if fields.insert(key.clone(), value).is_some() {
                        return None;
                    }
                    members.push((key, order));
                    if input.take('}') {
                        value = Json::Object(fields);
                        order = Order::Object(members);
                    } else {
                        if !input.take(',') {
                            return None;
                        }
                        stack.push(Parent::Object(fields, members, input.key()?));
                        break;
                    }
                }
            }
        }
    }
    None
}

// Only called on the bounded projection after applying native overrides.
pub(super) fn write(value: &Json, order: &Order, out: &mut String) -> io::Result<()> {
    match value {
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                let child = match order {
                    Order::Array(children) => children.get(&i).unwrap_or(&Order::Leaf),
                    _ => &Order::Leaf,
                };
                write(item, child, out)?;
            }
            out.push(']');
        }
        Json::Object(fields) => {
            out.push('{');
            let members = match order {
                Order::Object(members) => members.as_slice(),
                _ => &[],
            };
            let mut separator = "";
            let mut member = |key: &str, child: &Order| {
                out.push_str(separator);
                separator = ",";
                out.push_str(&Json::String(key.to_owned()).encode().map_err(|_| bad())?);
                out.push(':');
                write(fields.get(key).ok_or_else(bad)?, child, out)
            };
            for (key, child) in members {
                member(key, child)?;
            }
            // CLI overrides replace values in place or add new keys. Append
            // only the additions, in deterministic order.
            if fields.len() > members.len() {
                let seen: BTreeSet<_> = members.iter().map(|(k, _)| k).collect();
                for key in fields.keys().filter(|k| !seen.contains(k)) {
                    member(key, &Order::Leaf)?;
                }
            }
            out.push('}');
        }
        scalar => out.push_str(&scalar.encode().map_err(|_| bad())?),
    }
    Ok(())
}

#[test]
fn overrides_retain_existing_positions_and_append_new_keys() {
    let (mut json, order) = parse(br#"{"z":[0,{"b":false,"a":1}],"entry_name":"old"}"#).unwrap();
    let Json::Object(fields) = &mut json else { unreachable!() };
    fields.insert("entry_name".into(), Json::String("new".into()));
    fields.insert("resource_limits".into(), Json::parse(r#"{"steps":123}"#).unwrap());
    fields.insert("gds_search_paths".into(), Json::Array(Vec::new()));
    let mut text = String::new();
    write(&json, &order, &mut text).unwrap();
    assert_eq!(
        text,
        r#"{"z":[0,{"b":false,"a":1}],"entry_name":"new","gds_search_paths":[],"resource_limits":{"steps":123}}"#
    );
}
