//! Turns Checkstyle and PHPCS XML into the same shape as the other formats: `{ rule: { option } }`.

use quick_xml::{Reader, events::Event};
use serde_json::{Map, Value, json};
use std::path::Path;

#[derive(Default, Debug)]
struct Element {
    name: String,
    attrs: Map<String, Value>,
    children: Vec<Element>,
    text: String,
}

impl Element {
    fn attr(&self, k: &str) -> &str {
        self.attrs.get(k).and_then(Value::as_str).unwrap_or("")
    }

    fn named<'a>(&'a self, n: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.name == n)
    }

    fn properties(&self) -> Map<String, Value> {
        self.children
            .iter()
            .flat_map(|c| if c.name == "properties" { c.children.iter().collect() } else { vec![c] })
            .filter(|c| c.name == "property")
            .map(|c| (c.attr("name").to_string(), json!(c.attr("value"))))
            .collect()
    }
}

fn parse(text: &str) -> Result<Element, String> {
    let mut r = Reader::from_str(text);
    let mut stack = vec![Element::default()];
    loop {
        let ev = r.read_event().map_err(|e| e.to_string())?;
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let mut el = Element { name: e.local_name().as_ref().to_string(), ..Default::default() };
                for a in e.attributes() {
                    let a = a.map_err(|e| e.to_string())?;
                    let v = quick_xml::escape::unescape(&a.value).map_err(|e| e.to_string())?;
                    el.attrs.insert(a.key.as_ref().to_string(), json!(v));
                }
                stack.push(el);
                if matches!(ev, Event::Start(_)) {
                    continue;
                }
            }
            Event::Text(t) => {
                stack.last_mut().unwrap().text.push_str(&t);
                continue;
            }
            Event::End(_) => {}
            Event::Eof => break,
            _ => continue,
        }
        let done = stack.pop().unwrap();
        stack.last_mut().ok_or("mismatched tags")?.children.push(done);
    }
    let mut root = stack.pop().filter(|_| stack.is_empty()).ok_or("unclosed tag")?;
    root.children.pop().ok_or_else(|| "no elements".into())
}

pub fn checkstyle(text: &str, path: &Path) -> Result<Value, String> {
    let root = parse(text)?;
    let mut modules = Map::new();
    let mut suppressed = Vec::new();
    let mut props = root.properties();
    let severity = props.shift_remove("severity").unwrap_or(json!("error"));
    let mut queue: Vec<&Element> = root.named("module").collect();
    let mut excluded = Vec::new();
    // Look up rule names by `id`
    let mut ids: Vec<(String, String)> = Vec::new();
    let mut by_id = Vec::new();
    while !queue.is_empty() {
        let m = queue.remove(0);
        let name = m.attr("name").rsplit('.').next().unwrap_or("").trim_end_matches("Check");
        let mut p = m.properties();
        if name == "TreeWalker" {
            props.extend(p);
            queue.extend(m.named("module"));
            continue;
        }
        if name == "SuppressionFilter" {
            suppressed.extend(suppressions(&p, path)?);
            continue;
        }
        if name == "BeforeExecutionExclusionFileFilter" {
            excluded.extend(p.get("fileNamePattern").cloned());
            continue;
        }
        // The default suppression comments contain `CHECKSTYLE`, and the adapter already skips files with that word
        let formats = ["offCommentFormat", "onCommentFormat", "commentFormat"].iter().filter_map(|k| p.get(*k)?.as_str()).collect::<Vec<_>>();
        if matches!(name, "SuppressionCommentFilter" | "SuppressWithNearbyCommentFilter" | "SuppressWithPlainTextCommentFilter") && formats.iter().all(|f| f.contains("CHECKSTYLE")) {
            continue;
        }
        if name == "SuppressionXpathFilter" && p.get("optional") == Some(&json!("true")) && !resolve_config(&p, path).is_some_and(|f| f.is_file()) {
            continue;
        }
        if name == "SuppressionXpathSingleFilter" {
            match (p.get("checks").and_then(Value::as_str), p.get("id").and_then(Value::as_str)) {
                (Some(c), _) => suppressed.push(format!("^{c}|{c}")),
                (None, Some(id)) => by_id.push(id.to_string()),
                _ => suppressed.push(".*".into()),
            }
            continue;
        }
        if name.contains("Suppress") || name.ends_with("Filter") {
            // Suppression by comments or XPath cannot be reproduced
            if !matches!(name, "SuppressWarningsFilter" | "SuppressWarningsHolder") {
                suppressed.push(".*".into());
            }
            continue;
        }
        if let Some(id) = p.get("id").and_then(Value::as_str) {
            ids.push((id.into(), name.into()));
        }
        p.entry("severity").or_insert(severity.clone());
        // The same module can appear several times under different conditions, so it is dropped
        let v = if modules.contains_key(name) { json!({ "$ref": "several instances" }) } else { Value::Object(p) };
        modules.insert(name.into(), v);
    }
    suppressed.extend(ids.into_iter().filter(|(id, _)| by_id.contains(id)).map(|(_, name)| name));
    Ok(json!({ "modules": modules, "props": props, "suppressed": suppressed, "excluded": excluded }))
}

/// Paths like `${config_loc}/x.xml` are taken to be next to the config.
fn resolve_config(p: &Map<String, Value>, path: &Path) -> Option<std::path::PathBuf> {
    let file = p.get("file").and_then(Value::as_str)?;
    Some(path.parent()?.join(file.rsplit(['/', '}']).next()?))
}

/// Eclipse formatter settings
pub fn settings(text: &str) -> Result<Value, String> {
    let root = parse(text)?;
    let mut out = Map::new();
    let mut queue = vec![&root];
    while let Some(e) = queue.pop() {
        if e.name == "setting" {
            out.insert(e.attr("id").into(), json!(e.attr("value")));
        }
        queue.extend(e.children.iter());
    }
    if out.is_empty() { Err("no `<setting>` found".into()) } else { Ok(Value::Object(out)) }
}

/// The scope of a suppression is not checked: any rule it mentions is dropped everywhere.
fn suppressions(p: &Map<String, Value>, path: &Path) -> Result<Vec<String>, String> {
    let found = resolve_config(p, path).filter(|f| f.is_file());
    let Some(f) = found else {
        return Ok(if p.get("optional") == Some(&json!("true")) { vec![] } else { vec![".*".into()] });
    };
    let root = parse(&std::fs::read_to_string(f).map_err(|e| e.to_string())?)?;
    Ok(root
        .children
        .iter()
        .map(|s| match s.attr("checks") {
            "" => ".*".into(),
            c => format!("^{c}|{c}"),
        })
        .collect())
}

pub fn phpcs(text: &str) -> Result<Value, String> {
    let root = parse(text)?;
    let mut rules = Map::new();
    let mut exclude = Vec::new();
    for r in root.named("rule") {
        let name = r.attr("ref");
        exclude.extend(r.named("exclude").map(|e| e.attr("name").to_string()));
        let mut p = r.properties();
        if let Some(t) = r.named("type").next() {
            p.insert("severity".into(), json!(t.text.trim()));
        }
        let off = r.named("severity").any(|s| s.text.trim() == "0");
        // Settings per message, and exclusions limited to some paths, cannot be reproduced
        let v = if off {
            json!("off")
        } else if r.named("exclude-pattern").next().is_some() || r.named("include-pattern").next().is_some() {
            json!({ "$ref": "exclude-pattern" })
        } else if p.is_empty() {
            json!("error")
        } else {
            Value::Object(p)
        };
        if off && name.split('.').count() > 3 {
            exclude.push(name.into());
        }
        rules.shift_remove(name);
        rules.insert(name.into(), v);
    }
    let patterns: Vec<_> = root.named("exclude-pattern").map(|e| e.text.trim().to_string()).collect();
    Ok(json!({ "rules": rules, "exclude": exclude, "exclude-pattern": patterns }))
}
