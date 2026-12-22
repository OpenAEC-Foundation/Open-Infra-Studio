use roxmltree::Node;

use super::said;

pub fn words_in(node: Node) -> Option<String> {
    let texts = || node.descendants().filter(|n| n.is_text() && n.text().is_some_and(|t| !t.trim().is_empty()));
    let translated = |n: &Node| n.ancestors().any(|a| a.tag_name().name().starts_with("PT_Free"));
    let spoken: Vec<&str> = texts().filter(|n| !translated(n)).filter_map(|n| n.text()).collect();
    said(Some(&if spoken.is_empty() { texts().next()?.text()?.to_owned() } else { spoken.join(" ") }))
}

pub fn named<'a, 'i, 'n>(node: Node<'a, 'i>, name: &'n str) -> impl Iterator<Item = Node<'a, 'i>> + use<'a, 'i, 'n> {
    node.descendants().filter(move |n| n.tag_name().name() == name)
}

pub fn first_words(node: Node, name: &str) -> Option<String> {
    named(node, name).find_map(words_in)
}
