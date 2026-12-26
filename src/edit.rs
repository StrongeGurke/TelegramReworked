//! Text field logic. Text is UTF-16 because Windows, DirectWrite and Telegram
//! all count that way.

use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;

#[derive(Default)]
pub struct Edit {
    pub text: Vec<u16>,
    pub caret: usize,
    pub anchor: usize,
    pub multiline: bool,
    undo: Vec<(Vec<u16>, usize)>,
    /// Consecutive typing collapses into one undo step.
    typing: bool,
    /// Last drawn layout and its origin, used for hit testing.
    pub view: Option<(IDWriteTextLayout, f32, f32)>,
    pub scroll: f32,
}

impl Edit {
    pub fn string(&self) -> String {
        String::from_utf16_lossy(&self.text)
    }

    pub fn set(&mut self, s: &str) {
        self.text = s.encode_utf16().collect();
        self.caret = self.text.len();
        self.anchor = self.caret;
        self.undo.clear();
        self.typing = false;
        self.scroll = 0.0;
    }

    /// Clear and overwrite, for passwords and codes.
    pub fn wipe(&mut self) {
        self.text.fill(0);
        for (t, _) in &mut self.undo {
            t.fill(0);
        }
        self.set("");
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    pub fn selected(&self) -> String {
        let (a, b) = self.selection();
        String::from_utf16_lossy(&self.text[a..b])
    }

    fn checkpoint(&mut self) {
        if self.undo.len() == 100 {
            self.undo.remove(0);
        }
        self.undo.push((self.text.clone(), self.caret));
    }

    fn replace(&mut self, a: usize, b: usize, with: &[u16]) {
        self.text.splice(a..b, with.iter().copied());
        self.caret = a + with.len();
        self.anchor = self.caret;
    }

    pub fn type_char(&mut self, c: u16) {
        // Low surrogates continue the character that was just typed.
        if !self.typing || (c == 32 && !is_low(c)) {
            self.checkpoint();
        }
        self.typing = true;
        let (a, b) = self.selection();
        self.replace(a, b, &[c]);
    }

    pub fn insert(&mut self, s: &str) {
        self.checkpoint();
        self.typing = false;
        let clean: Vec<u16> = s
            .replace("\r\n", "\n")
            .chars()
            .map(|c| if c == '\n' && !self.multiline { ' ' } else { c })
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect::<String>()
            .encode_utf16()
            .collect();
        let (a, b) = self.selection();
        self.replace(a, b, &clean);
    }

    pub fn delete(&mut self, back: bool, word: bool) {
        let (mut a, mut b) = self.selection();
        if a == b {
            if back {
                a = if word { self.word_left(a) } else { self.prev(a) };
            } else {
                b = if word { self.word_right(b) } else { self.next(b) };
            }
        }
        if a != b {
            self.checkpoint();
            self.typing = false;
            self.replace(a, b, &[]);
        }
    }

    pub fn undo(&mut self) {
        if let Some((text, caret)) = self.undo.pop() {
            self.text = text;
            self.caret = caret;
            self.anchor = caret;
            self.typing = false;
        }
    }

    pub fn move_to(&mut self, at: usize, select: bool) {
        self.caret = self.snap(at.min(self.text.len()));
        self.typing = false;
        if !select {
            self.anchor = self.caret;
        }
    }

    pub fn left(&mut self, word: bool, select: bool) {
        let (a, b) = self.selection();
        let to = if a != b && !select {
            a
        } else if word {
            self.word_left(self.caret)
        } else {
            self.prev(self.caret)
        };
        self.move_to(to, select);
    }

    pub fn right(&mut self, word: bool, select: bool) {
        let (a, b) = self.selection();
        let to = if a != b && !select {
            b
        } else if word {
            self.word_right(self.caret)
        } else {
            self.next(self.caret)
        };
        self.move_to(to, select);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }

    /// Never leave the caret inside a surrogate pair.
    fn snap(&self, at: usize) -> usize {
        if at > 0 && at < self.text.len() && is_low(self.text[at]) { at - 1 } else { at }
    }

    /// Start of the user-perceived character before `at`.
    fn prev(&self, mut at: usize) -> usize {
        while at > 0 {
            at -= 1;
            if at > 0 && is_low(self.text[at]) {
                at -= 1;
            }
            let joined = at > 0 && self.text[at - 1] == ZWJ;
            if at == 0 || !(self.extends(at) || joined) {
                break;
            }
        }
        at
    }

    fn next(&self, at: usize) -> usize {
        let len = self.text.len();
        let step = |i: usize| i + 1 + (i + 1 < len && is_low(self.text[i + 1])) as usize;
        if at >= len {
            return len;
        }
        let mut i = step(at);
        while i < len && (self.extends(i) || self.text[i - 1] == ZWJ) {
            i = step(i);
        }
        i.min(len)
    }

    /// Does the code point at `i` attach to the one before it?
    fn extends(&self, i: usize) -> bool {
        match self.text[i] {
            ZWJ | 0xfe0e | 0xfe0f | 0x20e3 | 0x0300..=0x036f => true,
            // Skin tones U+1F3FB..U+1F3FF
            0xd83c => self.text.get(i + 1).is_some_and(|l| (0xdffb..=0xdfff).contains(l)),
            _ => false,
        }
    }

    fn word_left(&self, mut at: usize) -> usize {
        while at > 0 && !is_word(self.text[at - 1]) {
            at -= 1;
        }
        while at > 0 && is_word(self.text[at - 1]) {
            at -= 1;
        }
        at
    }

    fn word_right(&self, mut at: usize) -> usize {
        while at < self.text.len() && is_word(self.text[at]) {
            at += 1;
        }
        while at < self.text.len() && !is_word(self.text[at]) {
            at += 1;
        }
        at
    }
}

const ZWJ: u16 = 0x200d;

fn is_low(c: u16) -> bool {
    (0xdc00..0xe000).contains(&c)
}

fn is_word(c: u16) -> bool {
    char::from_u32(c as u32).is_none_or(|c| c.is_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(s: &str) -> Edit {
        let mut e = Edit { multiline: true, ..Default::default() };
        e.set(s);
        e
    }

    #[test]
    fn emoji_are_single_characters() {
        for emoji in ["😀", "👍🏽", "👨‍👩‍👧", "❤️"] {
            let mut e = edit(&format!("a{emoji}"));
            e.left(false, false);
            assert_eq!(e.caret, 1, "{emoji}");
            e.right(false, false);
            assert_eq!(e.caret, e.text.len(), "{emoji}");
            e.delete(true, false);
            assert_eq!(e.string(), "a", "{emoji}");
        }
    }

    #[test]
    fn words_and_selection() {
        let mut e = edit("hello brave world");
        e.delete(true, true);
        assert_eq!(e.string(), "hello brave ");
        e.left(true, true);
        assert_eq!(e.selected(), "brave ");
        e.insert("new");
        assert_eq!(e.string(), "hello new");
        e.select_all();
        e.type_char('x' as u16);
        assert_eq!(e.string(), "x");
    }

    #[test]
    fn undo_restores_steps() {
        let mut e = edit("");
        "ab".encode_utf16().for_each(|c| e.type_char(c));
        e.insert("PASTE");
        e.undo();
        assert_eq!(e.string(), "ab");
        e.undo();
        assert_eq!(e.string(), "");
        e.undo();
    }

    #[test]
    fn single_line_fields_reject_newlines() {
        let mut e = Edit::default();
        e.insert("a\r\nb\u{7}");
        assert_eq!(e.string(), "a b");
    }

    #[test]
    fn caret_never_splits_surrogates() {
        let mut e = edit("😀");
        e.move_to(1, false);
        assert_eq!(e.caret, 0);
    }
}
