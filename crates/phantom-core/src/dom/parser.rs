use std::cell::RefCell;

use html5ever::tokenizer::{
    states::{Rawtext, ScriptData},
    BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
    TokenizerResult,
};
use tendril::StrTendril;

use super::{DomArena, NodeData, NodeKey};

const MAX_DOM_NODES: usize = 50_000;
const MAX_DOM_DEPTH: usize = 256;

/// Streaming HTML parser supporting `<script>` pause/resume, `RawKind::ScriptData`,
/// safe `EndTag` stack matching, and `document.write()` inline insertion.
pub struct StreamingHtmlParser {
    tokenizer: Tokenizer<ArenaSink>,
    input_queue: BufferQueue,
}

struct ArenaSink {
    arena: RefCell<DomArena>,
    open_elements: RefCell<Vec<NodeKey>>,
}

impl ArenaSink {
    fn new(arena: DomArena) -> Self {
        let doc = arena.document;
        Self {
            arena: RefCell::new(arena),
            open_elements: RefCell::new(vec![doc]),
        }
    }

    fn current_parent(&self) -> NodeKey {
        self.open_elements
            .borrow()
            .last()
            .copied()
            .unwrap_or_else(|| self.arena.borrow().document)
    }
}

impl TokenSink for ArenaSink {
    type Handle = NodeKey;

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<Self::Handle> {
        match token {
            Token::TagToken(Tag {
                kind: TagKind::StartTag,
                name,
                attrs,
                self_closing,
            }) => {
                let tag_name = name.as_ref().to_ascii_lowercase();
                let attr_vec: Vec<(String, String)> = attrs
                    .into_iter()
                    .map(|a| (a.name.local.as_ref().to_string(), a.value.to_string()))
                    .collect();
                let parent = self.current_parent();
                let depth = self.open_elements.borrow().len();
                let elem = {
                    let mut arena = self.arena.borrow_mut();
                    if arena.nodes.len() >= MAX_DOM_NODES || depth >= MAX_DOM_DEPTH {
                        return TokenSinkResult::Continue;
                    }
                    let k = arena.create_element(&tag_name, attr_vec);
                    arena.append_child(parent, k);
                    k
                };
                if !self_closing && !is_void_element(&tag_name) {
                    self.open_elements.borrow_mut().push(elem);
                    if tag_name == "script" {
                        return TokenSinkResult::RawData(ScriptData);
                    }
                    if tag_name == "style" {
                        return TokenSinkResult::RawData(Rawtext);
                    }
                }
                TokenSinkResult::Continue
            }
            Token::TagToken(Tag {
                kind: TagKind::EndTag,
                name,
                ..
            }) => {
                let tag_name = name.as_ref().to_ascii_lowercase();
                let mut popped_script = None;
                {
                    let mut stack = self.open_elements.borrow_mut();
                    let arena = self.arena.borrow();
                    // Scan open_elements[1..] first so orphan closing tags (e.g. </span>)
                    // never pop <body> or <html>.
                    let match_pos = stack[1..].iter().rposition(|&k| {
                        matches!(
                            arena.nodes.get(k).map(|n| &n.data),
                            Some(NodeData::Element { tag_name: t, .. }) if t == &tag_name
                        )
                    });
                    if let Some(rel_idx) = match_pos {
                        let abs_idx = rel_idx + 1;
                        let closed = stack[abs_idx];
                        stack.truncate(abs_idx);
                        if tag_name == "script" {
                            popped_script = Some(closed);
                        }
                    }
                }
                if let Some(script_node) = popped_script {
                    return TokenSinkResult::Script(script_node);
                }
                TokenSinkResult::Continue
            }
            Token::CharacterTokens(text) => {
                let parent = self.current_parent();
                let mut arena = self.arena.borrow_mut();
                if arena.nodes.len() < MAX_DOM_NODES {
                    let text_node = arena.create_text(text.as_ref());
                    arena.append_child(parent, text_node);
                }
                TokenSinkResult::Continue
            }
            Token::CommentToken(text) => {
                let parent = self.current_parent();
                let mut arena = self.arena.borrow_mut();
                if arena.nodes.len() < MAX_DOM_NODES {
                    let comment_node = arena.create_comment(text.as_ref());
                    arena.append_child(parent, comment_node);
                }
                TokenSinkResult::Continue
            }
            _ => TokenSinkResult::Continue,
        }
    }
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Result of stepping the streaming HTML parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseStep {
    /// Paused at `</script>` with the script `NodeKey` ready for immediate execution.
    Script(NodeKey),
    /// Finished parsing all currently queued input.
    Done,
}

impl StreamingHtmlParser {
    pub fn new(html: &str) -> Self {
        let sink = ArenaSink::new(DomArena::new());
        let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
        let input_queue = BufferQueue::default();
        input_queue.push_back(StrTendril::from(html));
        Self {
            tokenizer,
            input_queue,
        }
    }

    /// Insert HTML into the front of the input stream (`document.write` semantics).
    pub fn document_write(&self, html: &str) {
        self.input_queue.push_front(StrTendril::from(html));
    }

    /// Advance tokenization until either a `</script>` pause point or end of input.
    pub fn step(&self) -> ParseStep {
        match self.tokenizer.feed(&self.input_queue) {
            TokenizerResult::Script(script_node) => ParseStep::Script(script_node),
            TokenizerResult::Done => {
                self.tokenizer.end();
                self.tokenizer.sink.arena.borrow_mut().ready_state = "complete".to_string();
                ParseStep::Done
            }
        }
    }

    /// Access the underlying `DomArena` mutably (e.g., during script execution).
    pub fn with_arena_mut<R>(&self, f: impl FnOnce(&mut DomArena) -> R) -> R {
        let mut arena = self.tokenizer.sink.arena.borrow_mut();
        f(&mut arena)
    }

    /// Access the underlying `DomArena` immutably.
    pub fn with_arena<R>(&self, f: impl FnOnce(&DomArena) -> R) -> R {
        let arena = self.tokenizer.sink.arena.borrow();
        f(&arena)
    }

    /// Temporarily takes the `DomArena` out of the parser (leaving a placeholder).
    pub fn take_arena(&self) -> DomArena {
        std::mem::take(&mut *self.tokenizer.sink.arena.borrow_mut())
    }

    /// Restores the `DomArena` back into the parser.
    pub fn put_arena(&self, arena: DomArena) {
        *self.tokenizer.sink.arena.borrow_mut() = arena;
    }

    /// Consume parser and return the completed `DomArena`.
    pub fn into_arena(self) -> DomArena {
        self.tokenizer.sink.arena.into_inner()
    }
}

/// Helper to drain all `<script>` elements in order with a callback (for tests and Tier-1 runner).
pub fn parse_with_scripts<F>(html: &str, mut on_script: F) -> DomArena
where
    F: FnMut(&StreamingHtmlParser, NodeKey),
{
    let parser = StreamingHtmlParser::new(html);
    while let ParseStep::Script(script_node) = parser.step() {
        parser.with_arena_mut(|a| a.current_script = Some(script_node));
        on_script(&parser, script_node);
        parser.with_arena_mut(|a| a.current_script = None);
    }
    parser.into_arena()
}
