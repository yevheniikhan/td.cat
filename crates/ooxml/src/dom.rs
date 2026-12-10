//! A minimal, lossless XML tree for OOXML parts.
//!
//! Every node keeps its raw bytes, so serialising an untouched tree reproduces the input
//! byte for byte. Only paragraphs that were actually translated get rewritten.

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Elem(Elem),
    /// Raw character data (still escaped).
    Text(String),
    /// Comment, processing instruction, CDATA, DOCTYPE, XML declaration — verbatim.
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Elem {
    /// Qualified name, e.g. `w:p`.
    pub name: String,
    /// Raw start tag, e.g. `<w:p w:rsidR="00AB">` (or the whole empty tag `<w:tab/>`).
    pub start: String,
    pub children: Vec<Node>,
    /// Raw end tag; empty for self-closing elements.
    pub end: String,
}

impl Elem {
    pub fn is_empty_tag(&self) -> bool {
        self.end.is_empty()
    }
    pub fn local(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }
    /// Raw XML of the element.
    pub fn raw(&self) -> String {
        let mut s = String::new();
        write_elem(self, &mut s);
        s
    }
    /// Raw XML of the children only.
    pub fn inner_raw(&self) -> String {
        let mut s = String::new();
        for c in &self.children {
            write_node(c, &mut s);
        }
        s
    }
    pub fn child(&self, name: &str) -> Option<&Elem> {
        self.children.iter().find_map(|n| match n {
            Node::Elem(e) if e.name == name => Some(e),
            _ => None,
        })
    }
    pub fn elems(&self) -> impl Iterator<Item = &Elem> {
        self.children.iter().filter_map(|n| if let Node::Elem(e) = n { Some(e) } else { None })
    }
    /// Attribute value from the raw start tag.
    pub fn attr(&self, key: &str) -> Option<String> {
        attr_of(&self.start, key)
    }
    /// Depth-first search for a descendant element.
    pub fn find(&self, name: &str) -> Option<&Elem> {
        for e in self.elems() {
            if e.name == name {
                return Some(e);
            }
            if let Some(f) = e.find(name) {
                return Some(f);
            }
        }
        None
    }
    pub fn contains(&self, name: &str) -> bool {
        self.find(name).is_some()
    }
}

pub fn attr_of(tag: &str, key: &str) -> Option<String> {
    let pat = format!("{key}=");
    let mut from = 0;
    while let Some(i) = tag[from..].find(&pat) {
        let at = from + i;
        let before_ok = at == 0 || tag.as_bytes()[at - 1].is_ascii_whitespace();
        let rest = &tag[at + pat.len()..];
        let q = rest.chars().next()?;
        if before_ok && (q == '"' || q == '\'') {
            let end = rest[1..].find(q)?;
            return Some(rest[1..1 + end].to_string());
        }
        from = at + pat.len();
    }
    None
}

fn write_node(n: &Node, out: &mut String) {
    match n {
        Node::Elem(e) => write_elem(e, out),
        Node::Text(t) | Node::Other(t) => out.push_str(t),
    }
}

fn write_elem(e: &Elem, out: &mut String) {
    out.push_str(&e.start);
    for c in &e.children {
        write_node(c, out);
    }
    out.push_str(&e.end);
}

pub fn serialize(nodes: &[Node]) -> String {
    let mut s = String::new();
    for n in nodes {
        write_node(n, &mut s);
    }
    s
}

fn tag_name(tag: &str) -> String {
    let t = tag.trim_start_matches('<').trim_start_matches('/');
    t.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("").to_string()
}

/// Parse an XML document (or fragment) into a lossless tree.
pub fn parse(xml: &str) -> anyhow::Result<Vec<Node>> {
    let b = xml.as_bytes();
    let mut i = 0;
    // stack of open elements
    let mut stack: Vec<Elem> = vec![];
    let mut root: Vec<Node> = vec![];
    fn push(stack: &mut [Elem], root: &mut Vec<Node>, n: Node) {
        if let Some(top) = stack.last_mut() {
            top.children.push(n);
        } else {
            root.push(n);
        }
    }
    while i < b.len() {
        if b[i] != b'<' {
            let j = xml[i..].find('<').map(|k| i + k).unwrap_or(b.len());
            push(&mut stack, &mut root, Node::Text(xml[i..j].to_string()));
            i = j;
            continue;
        }
        let rest = &xml[i..];
        let (end, kind) = if rest.starts_with("<!--") {
            (rest.find("-->").map(|k| i + k + 3), 'c')
        } else if rest.starts_with("<![CDATA[") {
            (rest.find("]]>").map(|k| i + k + 3), 'c')
        } else if rest.starts_with("<?") {
            (rest.find("?>").map(|k| i + k + 2), 'c')
        } else if rest.starts_with("<!") {
            (rest.find('>').map(|k| i + k + 1), 'c')
        } else {
            // tag: find '>' outside quotes
            let mut q: Option<u8> = None;
            let mut k = i + 1;
            let mut found = None;
            while k < b.len() {
                let c = b[k];
                match q {
                    Some(qc) if c == qc => q = None,
                    Some(_) => {}
                    None if c == b'"' || c == b'\'' => q = Some(c),
                    None if c == b'>' => {
                        found = Some(k + 1);
                        break;
                    }
                    None => {}
                }
                k += 1;
            }
            (found, 't')
        };
        let end = end.ok_or_else(|| anyhow::anyhow!("unterminated markup at byte {i}"))?;
        let raw = &xml[i..end];
        if kind == 'c' {
            push(&mut stack, &mut root, Node::Other(raw.to_string()));
        } else if raw.starts_with("</") {
            let name = tag_name(raw);
            let mut e = stack.pop().ok_or_else(|| anyhow::anyhow!("unexpected </{name}> at byte {i}"))?;
            if e.name != name {
                anyhow::bail!("mismatched </{name}> (open <{}>) at byte {i}", e.name);
            }
            e.end = raw.to_string();
            push(&mut stack, &mut root, Node::Elem(e));
        } else {
            let name = tag_name(raw);
            let e = Elem { name, start: raw.to_string(), children: vec![], end: String::new() };
            if raw.ends_with("/>") {
                push(&mut stack, &mut root, Node::Elem(e));
            } else {
                stack.push(e);
            }
        }
        i = end;
    }
    if let Some(e) = stack.last() {
        anyhow::bail!("unclosed <{}>", e.name);
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lossless() {
        let x = r#"<?xml version="1.0"?><!-- c --><w:document a="1>2"><w:p><w:r><w:t xml:space="preserve"> a &amp; b </w:t></w:r><w:tab/></w:p></w:document>"#;
        let t = parse(x).unwrap();
        assert_eq!(serialize(&t), x);
        let Node::Elem(d) = &t[2] else { panic!() };
        assert_eq!(d.attr("a").as_deref(), Some("1>2"));
        assert!(d.contains("w:tab"));
    }
}
