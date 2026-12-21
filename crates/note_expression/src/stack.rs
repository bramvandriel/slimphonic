//! The keys held, oldest first: the list a monophonic instrument returns along when the sounding
//! key is let go (last note priority).

/// Each key at most once, so 128 entries always hold them (no allocation).
#[derive(Clone, Copy)]
pub struct NoteStack {
    keys: [u8; 128],
    len: usize,
}

impl Default for NoteStack {
    fn default() -> Self {
        Self {
            keys: [0; 128],
            len: 0,
        }
    }
}

impl NoteStack {
    /// `key` as the newest held key.
    pub fn push(&mut self, key: u8) {
        self.remove(key);
        if self.len < self.keys.len() {
            self.keys[self.len] = key;
            self.len += 1;
        }
    }

    /// Forgets `key`, if held.
    pub fn remove(&mut self, key: u8) {
        if let Some(i) = self.keys[..self.len].iter().position(|&k| k == key) {
            self.keys.copy_within(i + 1..self.len, i);
            self.len -= 1;
        }
    }

    /// The newest key still held.
    pub fn top(&self) -> Option<u8> {
        self.len.checked_sub(1).map(|i| self.keys[i])
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}
