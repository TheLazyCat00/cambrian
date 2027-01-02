//! The retained UI tree an app describes, and the changes an app can make to it.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::{DrawCommand, EventKind, InteractionState, NodeKind, Semantics, StyleProp};

pub type NodeId = u32;

/// The root box, which always exists.
pub const ROOT: NodeId = 0;

/// The most nodes an app may have at once, attached or not.
pub const MAX_NODES: usize = 100_000;
/// How many ancestors a node may have when something is put inside it.
const MAX_DEPTH: usize = 256;
/// The most text one node may hold, in bytes.
const MAX_TEXT: usize = 1 << 20;
/// The most properties in one style.
const MAX_STYLE_PROPS: usize = 256;
/// The longest URL a link may have, in bytes.
const MAX_URL: usize = 8192;
/// The most commands in one surface's drawing.
pub const MAX_DRAW_COMMANDS: usize = 50_000;
/// The most path segments in one surface's drawing, over all its paths.
pub const MAX_PATH_SEGMENTS: usize = 500_000;

/// One change to the tree. These mirror the calls of the `tree` interface.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Mutation {
    CreateNode {
        id: NodeId,
        kind: NodeKind,
    },
    SetText {
        id: NodeId,
        text: String,
    },
    SetStyle {
        id: NodeId,
        style: Vec<StyleProp>,
    },
    SetStateStyle {
        id: NodeId,
        state: InteractionState,
        style: Vec<StyleProp>,
    },
    SetSemantics {
        id: NodeId,
        semantics: Semantics,
    },
    SetDrawing {
        id: NodeId,
        commands: Vec<DrawCommand>,
    },
    SetLink {
        id: NodeId,
        url: Option<String>,
    },
    AppendChild {
        parent: NodeId,
        child: NodeId,
    },
    InsertBefore {
        parent: NodeId,
        child: NodeId,
        before: NodeId,
    },
    Remove {
        id: NodeId,
    },
    Listen {
        id: NodeId,
        kind: EventKind,
    },
    Unlisten {
        id: NodeId,
        kind: EventKind,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub kind: NodeKind,
    pub text: String,
    pub style: Vec<StyleProp>,
    pub hover_style: Vec<StyleProp>,
    pub active_style: Vec<StyleProp>,
    pub focus_style: Vec<StyleProp>,
    pub semantics: Option<Semantics>,
    /// Where a click on the node takes the tab, as the app wrote it.
    pub link: Option<String>,
    /// What a surface draws. Shared, so drawing a frame does not copy it.
    pub drawing: Arc<[DrawCommand]>,
    pub children: Vec<NodeId>,
    pub listens_click: bool,
    pub listens_text_changed: bool,
    pub listens_resized: bool,
    pub listens_pointer: bool,
    pub listens_wheel: bool,
    pub listens_keys: bool,
    parent: Option<NodeId>,
}

impl Node {
    fn new(kind: NodeKind) -> Self {
        Self {
            kind,
            text: String::new(),
            style: Vec::new(),
            hover_style: Vec::new(),
            active_style: Vec::new(),
            focus_style: Vec::new(),
            semantics: None,
            link: None,
            drawing: Arc::default(),
            children: Vec::new(),
            listens_click: false,
            listens_text_changed: false,
            listens_resized: false,
            listens_pointer: false,
            listens_wheel: false,
            listens_keys: false,
            parent: None,
        }
    }

    fn can_have_children(&self) -> bool {
        matches!(self.kind, NodeKind::Box | NodeKind::Scroll)
    }
}

/// Why a change was refused. An app that makes such a change is stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum TreeError {
    UnknownNode(NodeId),
    NodeExists(NodeId),
    /// The root cannot be removed or given a parent.
    RootIsFixed,
    /// The node would end up inside itself.
    Cycle(NodeId),
    TooDeep,
    TooManyNodes,
    /// Only boxes and scroll nodes have children.
    CannotHaveChildren(NodeId),
    /// Only text nodes and text inputs have text.
    CannotHaveText(NodeId),
    /// Only surfaces are drawn in.
    CannotBeDrawnIn(NodeId),
    /// `insert-before` named a node that is not a child of the parent.
    NotAChild {
        parent: NodeId,
        node: NodeId,
    },
    TooLarge(NodeId),
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownNode(id) => write!(f, "node {id} does not exist"),
            Self::NodeExists(id) => write!(f, "node {id} already exists"),
            Self::RootIsFixed => write!(f, "the root node cannot be removed or moved"),
            Self::Cycle(id) => write!(f, "node {id} cannot be placed inside itself"),
            Self::TooDeep => write!(f, "the tree is nested more than {MAX_DEPTH} levels deep"),
            Self::TooManyNodes => write!(f, "more than {MAX_NODES} nodes"),
            Self::CannotHaveChildren(id) => write!(f, "node {id} cannot have children"),
            Self::CannotHaveText(id) => write!(f, "node {id} cannot have text"),
            Self::CannotBeDrawnIn(id) => write!(f, "node {id} is not a surface"),
            Self::NotAChild { parent, node } => {
                write!(f, "node {node} is not a child of node {parent}")
            }
            Self::TooLarge(id) => write!(
                f,
                "the text, style, link or drawing given to node {id} is too large"
            ),
        }
    }
}

impl std::error::Error for TreeError {}

#[derive(Debug, Clone, PartialEq)]
pub struct Tree {
    nodes: HashMap<NodeId, Node>,
}

/// The kind of event an event is, as nodes listen for them.
pub fn kind_of(event: &crate::Event) -> EventKind {
    use crate::Event;
    match event {
        Event::Click => EventKind::Click,
        Event::TextChanged(_) => EventKind::TextChanged,
        Event::Resized(_) => EventKind::Resized,
        Event::PointerDown(_) | Event::PointerMoved(_) | Event::PointerUp(_) => EventKind::Pointer,
        Event::Wheel(_) => EventKind::Wheel,
        Event::KeyDown(_) => EventKind::Keys,
    }
}

impl Default for Tree {
    fn default() -> Self {
        Self::new()
    }
}

impl Tree {
    /// A tree with only the root box.
    pub fn new() -> Self {
        Self {
            nodes: HashMap::from([(ROOT, Node::new(NodeKind::Box))]),
        }
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Every node, in no particular order.
    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &Node)> {
        self.nodes.iter().map(|(&id, node)| (id, node))
    }

    /// Whether node `id` is there and listens for events of `kind`.
    pub fn listens(&self, id: NodeId, kind: EventKind) -> bool {
        self.nodes.get(&id).is_some_and(|node| match kind {
            EventKind::Click => node.listens_click,
            EventKind::TextChanged => node.listens_text_changed,
            EventKind::Resized => node.listens_resized,
            EventKind::Pointer => node.listens_pointer,
            EventKind::Wheel => node.listens_wheel,
            EventKind::Keys => node.listens_keys,
        })
    }

    /// The node `id` is inside, if it is in the tree and not the root.
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes.get(&id)?.parent
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    /// Records what the user typed into a text input. Returns whether `id`
    /// is a text input.
    pub fn set_input_text(&mut self, id: NodeId, text: String) -> bool {
        match self.nodes.get_mut(&id) {
            Some(node) if node.kind == NodeKind::TextInput && text.len() <= MAX_TEXT => {
                node.text = text;
                true
            }
            _ => false,
        }
    }

    /// Applies one commit's changes in order. On an error the tree is left
    /// part-way through the batch; the app that sent it is to be stopped, so
    /// the tree is not shown again.
    pub fn apply(&mut self, batch: Vec<Mutation>) -> Result<(), TreeError> {
        batch
            .into_iter()
            .try_for_each(|mutation| self.apply_one(mutation))
    }

    fn apply_one(&mut self, mutation: Mutation) -> Result<(), TreeError> {
        match mutation {
            Mutation::CreateNode { id, kind } => {
                if self.nodes.contains_key(&id) {
                    return Err(TreeError::NodeExists(id));
                }
                if self.nodes.len() >= MAX_NODES {
                    return Err(TreeError::TooManyNodes);
                }
                self.nodes.insert(id, Node::new(kind));
            }
            Mutation::SetText { id, text } => {
                let node = self.node_mut(id)?;
                if !matches!(node.kind, NodeKind::Text | NodeKind::TextInput) {
                    return Err(TreeError::CannotHaveText(id));
                }
                if text.len() > MAX_TEXT {
                    return Err(TreeError::TooLarge(id));
                }
                node.text = text;
            }
            Mutation::SetStyle { id, style } => {
                self.node_mut(id)?.style = checked_style(id, style)?;
            }
            Mutation::SetStateStyle { id, state, style } => {
                let node = self.node_mut(id)?;
                let style = checked_style(id, style)?;
                match state {
                    InteractionState::Hover => node.hover_style = style,
                    InteractionState::Active => node.active_style = style,
                    InteractionState::Focus => node.focus_style = style,
                }
            }
            Mutation::SetSemantics { id, semantics } => {
                if semantics
                    .label
                    .as_ref()
                    .is_some_and(|label| label.len() > MAX_TEXT)
                {
                    return Err(TreeError::TooLarge(id));
                }
                self.node_mut(id)?.semantics = Some(semantics);
            }
            Mutation::SetLink { id, url } => {
                if url.as_ref().is_some_and(|url| url.len() > MAX_URL) {
                    return Err(TreeError::TooLarge(id));
                }
                self.node_mut(id)?.link = url;
            }
            Mutation::SetDrawing { id, commands } => {
                let node = self.node_mut(id)?;
                if node.kind != NodeKind::Surface {
                    return Err(TreeError::CannotBeDrawnIn(id));
                }
                if !drawing_fits(&commands) {
                    return Err(TreeError::TooLarge(id));
                }
                node.drawing = commands.into();
            }
            Mutation::AppendChild { parent, child } => {
                self.check_can_adopt(parent, child)?;
                self.detach(child);
                self.node_mut(parent)?.children.push(child);
                self.node_mut(child)?.parent = Some(parent);
            }
            Mutation::InsertBefore {
                parent,
                child,
                before,
            } => {
                self.check_can_adopt(parent, child)?;
                let not_a_child = TreeError::NotAChild {
                    parent,
                    node: before,
                };
                if before == child || self.node_mut(before)?.parent != Some(parent) {
                    return Err(not_a_child);
                }
                self.detach(child);
                let siblings = &mut self.node_mut(parent)?.children;
                let index = siblings
                    .iter()
                    .position(|&id| id == before)
                    .ok_or(not_a_child)?;
                siblings.insert(index, child);
                self.node_mut(child)?.parent = Some(parent);
            }
            Mutation::Remove { id } => {
                if id == ROOT {
                    return Err(TreeError::RootIsFixed);
                }
                self.node_mut(id)?;
                self.detach(id);
                let mut doomed = vec![id];
                while let Some(id) = doomed.pop() {
                    if let Some(node) = self.nodes.remove(&id) {
                        doomed.extend(node.children);
                    }
                }
            }
            Mutation::Listen { id, kind } => self.set_listening(id, kind, true)?,
            Mutation::Unlisten { id, kind } => self.set_listening(id, kind, false)?,
        }
        Ok(())
    }

    fn node_mut(&mut self, id: NodeId) -> Result<&mut Node, TreeError> {
        self.nodes.get_mut(&id).ok_or(TreeError::UnknownNode(id))
    }

    fn set_listening(&mut self, id: NodeId, kind: EventKind, on: bool) -> Result<(), TreeError> {
        let node = self.node_mut(id)?;
        match kind {
            EventKind::Click => node.listens_click = on,
            EventKind::TextChanged => node.listens_text_changed = on,
            EventKind::Resized => node.listens_resized = on,
            EventKind::Pointer => node.listens_pointer = on,
            EventKind::Wheel => node.listens_wheel = on,
            EventKind::Keys => node.listens_keys = on,
        }
        Ok(())
    }

    /// Checks that `child` may become a child of `parent`.
    fn check_can_adopt(&mut self, parent: NodeId, child: NodeId) -> Result<(), TreeError> {
        if child == ROOT {
            return Err(TreeError::RootIsFixed);
        }
        self.node_mut(child)?;
        if !self.node_mut(parent)?.can_have_children() {
            return Err(TreeError::CannotHaveChildren(parent));
        }
        // `child` must not be `parent` or one of its ancestors. The walk is
        // bounded, which also bounds what an app can make each change cost.
        let mut ancestor = Some(parent);
        for _ in 0..MAX_DEPTH {
            match ancestor {
                Some(id) if id == child => return Err(TreeError::Cycle(child)),
                Some(id) => ancestor = self.nodes[&id].parent,
                None => return Ok(()),
            }
        }
        Err(TreeError::TooDeep)
    }

    /// Takes a node out of its parent's children, if it has a parent.
    fn detach(&mut self, id: NodeId) {
        let Some(parent) = self.nodes.get_mut(&id).and_then(|node| node.parent.take()) else {
            return;
        };
        if let Some(parent) = self.nodes.get_mut(&parent) {
            parent.children.retain(|&child| child != id);
        }
    }
}

/// Whether a drawing is within what one surface may hold.
fn drawing_fits(commands: &[DrawCommand]) -> bool {
    if commands.len() > MAX_DRAW_COMMANDS {
        return false;
    }
    let mut segments = 0;
    let mut text = 0;
    for command in commands {
        match command {
            DrawCommand::Rectangle(_) => {}
            DrawCommand::FillPath(path) => segments += path.segments.len(),
            DrawCommand::StrokePath(path) => segments += path.segments.len(),
            DrawCommand::Text(line) => text += line.text.len(),
        }
    }
    segments <= MAX_PATH_SEGMENTS && text <= MAX_TEXT
}

fn checked_style(id: NodeId, style: Vec<StyleProp>) -> Result<Vec<StyleProp>, TreeError> {
    if style.len() > MAX_STYLE_PROPS {
        return Err(TreeError::TooLarge(id));
    }
    Ok(style)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(id: NodeId, kind: NodeKind) -> Mutation {
        Mutation::CreateNode { id, kind }
    }

    fn append(parent: NodeId, child: NodeId) -> Mutation {
        Mutation::AppendChild { parent, child }
    }

    fn tree_with(batch: Vec<Mutation>) -> Tree {
        let mut tree = Tree::new();
        tree.apply(batch).unwrap();
        tree
    }

    fn children(tree: &Tree, id: NodeId) -> &[NodeId] {
        &tree.node(id).unwrap().children
    }

    #[test]
    fn builds_a_tree_and_keeps_children_in_order() {
        let tree = tree_with(vec![
            create(1, NodeKind::Box),
            create(2, NodeKind::Text),
            create(3, NodeKind::Text),
            Mutation::SetText {
                id: 2,
                text: "two".into(),
            },
            append(ROOT, 1),
            append(1, 3),
            Mutation::InsertBefore {
                parent: 1,
                child: 2,
                before: 3,
            },
        ]);
        assert_eq!(children(&tree, ROOT), [1]);
        assert_eq!(children(&tree, 1), [2, 3]);
        assert_eq!(tree.node(2).unwrap().text, "two");
    }

    #[test]
    fn appending_a_node_that_has_a_parent_moves_it() {
        let mut tree = tree_with(vec![
            create(1, NodeKind::Box),
            create(2, NodeKind::Box),
            create(3, NodeKind::Text),
            append(ROOT, 1),
            append(ROOT, 2),
            append(1, 3),
        ]);
        tree.apply(vec![append(2, 3)]).unwrap();
        assert_eq!(children(&tree, 1), [] as [NodeId; 0]);
        assert_eq!(children(&tree, 2), [3]);
        // Appending to the same parent again moves it to the end.
        tree.apply(vec![append(ROOT, 1)]).unwrap();
        assert_eq!(children(&tree, ROOT), [2, 1]);
    }

    #[test]
    fn removing_a_node_destroys_what_is_inside_it_and_frees_the_numbers() {
        let mut tree = tree_with(vec![
            create(1, NodeKind::Box),
            create(2, NodeKind::Box),
            create(3, NodeKind::Text),
            append(ROOT, 1),
            append(1, 2),
            append(2, 3),
        ]);
        tree.apply(vec![Mutation::Remove { id: 1 }]).unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(children(&tree, ROOT), [] as [NodeId; 0]);
        tree.apply(vec![create(3, NodeKind::Box)]).unwrap();
    }

    #[test]
    fn refuses_changes_that_would_corrupt_the_tree() {
        let batch = || {
            vec![
                create(1, NodeKind::Box),
                create(2, NodeKind::Box),
                append(1, 2),
            ]
        };
        let refuse = |mutation| tree_with(batch()).apply(vec![mutation]).unwrap_err();

        assert_eq!(refuse(create(1, NodeKind::Box)), TreeError::NodeExists(1));
        assert_eq!(
            refuse(create(ROOT, NodeKind::Box)),
            TreeError::NodeExists(ROOT)
        );
        assert_eq!(refuse(append(1, 9)), TreeError::UnknownNode(9));
        assert_eq!(refuse(append(9, 1)), TreeError::UnknownNode(9));
        assert_eq!(refuse(append(1, 1)), TreeError::Cycle(1));
        assert_eq!(refuse(append(2, 1)), TreeError::Cycle(1));
        assert_eq!(refuse(append(1, ROOT)), TreeError::RootIsFixed);
        assert_eq!(
            refuse(Mutation::Remove { id: ROOT }),
            TreeError::RootIsFixed
        );
        assert_eq!(
            refuse(Mutation::InsertBefore {
                parent: ROOT,
                child: 1,
                before: 2
            }),
            TreeError::NotAChild {
                parent: ROOT,
                node: 2
            }
        );
        assert_eq!(
            refuse(Mutation::InsertBefore {
                parent: 1,
                child: 2,
                before: 2
            }),
            TreeError::NotAChild { parent: 1, node: 2 }
        );
        assert_eq!(
            refuse(Mutation::SetText {
                id: 1,
                text: "x".into()
            }),
            TreeError::CannotHaveText(1)
        );
    }

    #[test]
    fn only_surfaces_are_drawn_in_and_drawings_are_bounded() {
        use crate::{Color, Point, Rectangle, Size, StrokedPath};
        let black = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let square = DrawCommand::Rectangle(Rectangle {
            origin: Point { x: 0.0, y: 0.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
            corner_radius: 0.0,
            fill: Some(black),
            border: None,
        });
        let draw = |id, commands| Mutation::SetDrawing { id, commands };
        let mut tree = tree_with(vec![
            create(1, NodeKind::Surface),
            create(2, NodeKind::Box),
            create(3, NodeKind::Text),
            append(ROOT, 1),
        ]);

        tree.apply(vec![draw(1, vec![square.clone(); 3])]).unwrap();
        assert_eq!(tree.node(1).unwrap().drawing.len(), 3);
        // A new drawing replaces the old one.
        tree.apply(vec![draw(1, vec![square.clone()])]).unwrap();
        assert_eq!(tree.node(1).unwrap().drawing.len(), 1);

        assert_eq!(
            tree.apply(vec![draw(2, vec![square.clone()])]),
            Err(TreeError::CannotBeDrawnIn(2))
        );
        assert_eq!(
            tree.apply(vec![append(1, 3)]),
            Err(TreeError::CannotHaveChildren(1))
        );
        assert_eq!(
            tree.apply(vec![draw(1, vec![square; MAX_DRAW_COMMANDS + 1])]),
            Err(TreeError::TooLarge(1))
        );
        let long = DrawCommand::StrokePath(StrokedPath {
            segments: vec![crate::PathSegment::Close; MAX_PATH_SEGMENTS / 2 + 1],
            width: 1.0,
            color: black,
        });
        assert_eq!(
            tree.apply(vec![draw(1, vec![long.clone(), long])]),
            Err(TreeError::TooLarge(1))
        );
    }

    #[test]
    fn text_nodes_cannot_have_children() {
        let mut tree = tree_with(vec![create(1, NodeKind::Text), create(2, NodeKind::Text)]);
        assert_eq!(
            tree.apply(vec![append(1, 2)]),
            Err(TreeError::CannotHaveChildren(1))
        );
    }

    #[test]
    fn nesting_and_node_count_are_bounded() {
        let mut tree = Tree::new();
        let chain = (1..=MAX_DEPTH as NodeId)
            .flat_map(|id| [create(id, NodeKind::Box), append(id - 1, id)])
            .collect();
        assert_eq!(tree.apply(chain), Err(TreeError::TooDeep));

        let mut tree = Tree::new();
        let many = (1..=MAX_NODES as NodeId)
            .map(|id| create(id, NodeKind::Box))
            .collect();
        assert_eq!(tree.apply(many), Err(TreeError::TooManyNodes));
    }

    #[test]
    fn listening_can_be_switched_on_and_off() {
        let mut tree = tree_with(vec![
            create(1, NodeKind::Box),
            Mutation::Listen {
                id: 1,
                kind: EventKind::Click,
            },
        ]);
        assert!(tree.node(1).unwrap().listens_click);
        tree.apply(vec![Mutation::Unlisten {
            id: 1,
            kind: EventKind::Click,
        }])
        .unwrap();
        assert!(!tree.node(1).unwrap().listens_click);
    }
}
