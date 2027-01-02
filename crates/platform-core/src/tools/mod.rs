//! What the developer tools know, apart from how they are drawn: the
//! console's lines and a page's history. The browser draws them in panes
//! of its own; the build for other browsers hands them to a script.

pub mod access;
pub mod console;
pub mod faults;
pub mod find;
pub mod har;
pub mod history;
pub mod network;
pub mod speed;

use crate::{EventKind, InteractionState, Mutation, NodeId, ROOT, Tree};

/// The changes that build `tree` from nothing: what to hand a renderer
/// that is to show a page as it stood at some moment.
pub fn as_batch(tree: &Tree) -> Vec<Mutation> {
    let mut batch = Vec::new();
    let mut waiting: Vec<(NodeId, NodeId)> = Vec::new();
    let children = |id: NodeId| tree.node(id).map(|node| node.children.clone());
    for child in children(ROOT).unwrap_or_default().into_iter().rev() {
        waiting.push((ROOT, child));
    }
    while let Some((parent, id)) = waiting.pop() {
        let Some(node) = tree.node(id) else {
            continue;
        };
        batch.push(Mutation::CreateNode {
            id,
            kind: node.kind,
        });
        if !node.text.is_empty() {
            let text = node.text.clone();
            batch.push(Mutation::SetText { id, text });
        }
        if !node.style.is_empty() {
            let style = node.style.clone();
            batch.push(Mutation::SetStyle { id, style });
        }
        for (state, style) in [
            (InteractionState::Hover, &node.hover_style),
            (InteractionState::Active, &node.active_style),
            (InteractionState::Focus, &node.focus_style),
        ] {
            if !style.is_empty() {
                let style = style.clone();
                batch.push(Mutation::SetStateStyle { id, state, style });
            }
        }
        if let Some(semantics) = node.semantics.clone() {
            batch.push(Mutation::SetSemantics { id, semantics });
        }
        if !node.drawing.is_empty() {
            let commands = node.drawing.to_vec();
            batch.push(Mutation::SetDrawing { id, commands });
        }
        if node.link.is_some() {
            let url = node.link.clone();
            batch.push(Mutation::SetLink { id, url });
        }
        for (listens, kind) in [
            (node.listens_click, EventKind::Click),
            (node.listens_text_changed, EventKind::TextChanged),
            (node.listens_resized, EventKind::Resized),
            (node.listens_pointer, EventKind::Pointer),
            (node.listens_wheel, EventKind::Wheel),
            (node.listens_keys, EventKind::Keys),
        ] {
            if listens {
                batch.push(Mutation::Listen { id, kind });
            }
        }
        batch.push(Mutation::AppendChild { parent, child: id });
        for child in node.children.iter().rev() {
            waiting.push((id, *child));
        }
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Format, read};

    #[test]
    fn a_tree_is_built_again_from_its_own_batch() {
        let markup = b"document 1\ncolumn gap=8 {\n  \"One\" role=heading hover:text-color=#ff0000\n  row { \"Two\" link=/two \"Three\" }\n}\n";
        let mut tree = Tree::new();
        for batch in read(Format::Text, markup).unwrap() {
            tree.apply(batch).unwrap();
        }
        let mut again = Tree::new();
        again.apply(as_batch(&tree)).unwrap();
        assert_eq!(again.len(), tree.len());
        assert!(crate::tools::console::differences(&tree, &again).is_empty());
    }
}
