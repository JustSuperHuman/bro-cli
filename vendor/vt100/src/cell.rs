use unicode_width::UnicodeWidthChar as _;

// Bro: a cell is 24 bytes. One character fits in the cell itself; longer text (an emoji with modifiers, say) and an
// OSC 8 target are rare and live behind a pointer, which the cells of one link share.
const CONTENT_BYTES: usize = 22;
const INLINE_BYTES: usize = 4;

const IS_WIDE: u8 = 0b1000_0000;
const IS_WIDE_CONTINUATION: u8 = 0b0100_0000;
const LEN_BITS: u8 = 0b0001_1111;

/// Represents a single terminal cell.
#[derive(Clone, Debug, Eq)]
pub struct Cell {
    extra: Option<std::sync::Arc<Extra>>,
    // Unused bytes are 0, so cells without `extra` compare as they are.
    contents: [u8; INLINE_BYTES],
    len: u8,
    attrs: crate::attrs::Attrs,
}

const _: () = assert!(std::mem::size_of::<Cell>() == 24);

/// What few cells have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Extra {
    /// The whole text, when it's longer than `INLINE_BYTES`.
    text: String,
    hyperlink: Option<std::sync::Arc<str>>,
}

impl Extra {
    pub(crate) fn link(target: std::sync::Arc<str>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            text: String::new(),
            hyperlink: Some(target),
        })
    }
}

/// An empty cell, for the ones a row in the scrollback doesn't store.
pub(crate) static BLANK: Cell = Cell::new();

impl Default for Cell {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq<Self> for Cell {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len {
            return false;
        }
        if self.attrs != other.attrs {
            return false;
        }
        if self.extra.is_none() && other.extra.is_none() {
            return self.contents == other.contents;
        }
        self.hyperlink() == other.hyperlink()
            && self.contents() == other.contents()
    }
}

impl Cell {
    pub(crate) const fn new() -> Self {
        Self::blank(crate::attrs::Attrs::DEFAULT)
    }

    pub(crate) const fn blank(attrs: crate::attrs::Attrs) -> Self {
        Self {
            extra: None,
            contents: [0; INLINE_BYTES],
            len: 0,
            attrs,
        }
    }

    fn len(&self) -> usize {
        usize::from(self.len & LEN_BITS)
    }

    pub(crate) fn set(&mut self, c: char, a: crate::attrs::Attrs) {
        self.put(c, c.width().unwrap_or(1) > 1, a, None);
    }

    /// `set`, for a character whose width is known.
    #[inline]
    pub(crate) fn put(
        &mut self,
        c: char,
        wide: bool,
        attrs: crate::attrs::Attrs,
        extra: Option<std::sync::Arc<Extra>>,
    ) {
        let mut contents = [0; INLINE_BYTES];
        // at most 4, so it always fits
        #[allow(clippy::cast_possible_truncation)]
        let len = c.encode_utf8(&mut contents).len() as u8;
        *self = Self {
            extra,
            contents,
            len: len | if wide { IS_WIDE } else { 0 },
            attrs,
        };
    }

    pub(crate) fn append(&mut self, c: char) {
        let len = self.len();
        if len >= CONTENT_BYTES - 4 {
            return;
        }
        if len == 0 {
            self.contents[0] = b' ';
            self.len += 1;
        }

        let len = self.len();
        if len + c.len_utf8() <= INLINE_BYTES {
            c.encode_utf8(&mut self.contents[len..]);
        } else {
            let mut text = self.contents().to_string();
            text.push(c);
            let extra = self.extra.get_or_insert_default();
            std::sync::Arc::make_mut(extra).text = text;
        }
        // we already checked that this stays within CONTENT_BYTES
        self.len += u8::try_from(c.len_utf8()).unwrap();
    }

    pub(crate) fn clear(&mut self, attrs: crate::attrs::Attrs) {
        *self = Self::blank(attrs);
    }

    /// Returns the OSC 8 hyperlink target associated with this cell, if any.
    #[must_use]
    pub fn hyperlink(&self) -> Option<&str> {
        self.extra.as_ref()?.hyperlink.as_deref()
    }

    pub(crate) fn set_extra(&mut self, extra: Option<std::sync::Arc<Extra>>) {
        self.extra = extra;
    }

    /// Returns the text contents of the cell.
    ///
    /// Can include multiple unicode characters if combining characters are
    /// used, but will contain at most one character with a non-zero character
    /// width.
    // Since contents has been constructed by appending chars encoded as UTF-8 it will be valid UTF-8
    #[allow(clippy::missing_panics_doc)]
    #[must_use]
    pub fn contents(&self) -> &str {
        match &self.extra {
            Some(extra) if self.len() > INLINE_BYTES => &extra.text,
            _ => std::str::from_utf8(&self.contents[..self.len()]).unwrap(),
        }
    }

    /// Returns whether the cell contains any text data.
    #[must_use]
    pub fn has_contents(&self) -> bool {
        self.len() > 0
    }

    /// Returns whether the text data in the cell represents a wide character.
    #[must_use]
    pub fn is_wide(&self) -> bool {
        self.len & IS_WIDE != 0
    }

    /// Returns whether the cell contains the second half of a wide character
    /// (in other words, whether the previous cell in the row contains a wide
    /// character)
    #[must_use]
    pub fn is_wide_continuation(&self) -> bool {
        self.len & IS_WIDE_CONTINUATION != 0
    }

    pub(crate) fn set_wide_continuation(&mut self, wide: bool) {
        if wide {
            self.len |= IS_WIDE_CONTINUATION;
        } else {
            self.len &= !IS_WIDE_CONTINUATION;
        }
    }

    pub(crate) fn attrs(&self) -> &crate::attrs::Attrs {
        &self.attrs
    }

    /// Returns the foreground color of the cell.
    #[must_use]
    pub fn fgcolor(&self) -> crate::Color {
        self.attrs.fgcolor
    }

    /// Returns the background color of the cell.
    #[must_use]
    pub fn bgcolor(&self) -> crate::Color {
        self.attrs.bgcolor
    }

    /// Returns whether the cell should be rendered with the bold text
    /// attribute.
    #[must_use]
    pub fn bold(&self) -> bool {
        self.attrs.bold()
    }

    /// Returns whether the cell should be rendered with the dim text
    /// attribute.
    #[must_use]
    pub fn dim(&self) -> bool {
        self.attrs.dim()
    }

    /// Returns whether the cell should be rendered with the italic text
    /// attribute.
    #[must_use]
    pub fn italic(&self) -> bool {
        self.attrs.italic()
    }

    /// Returns whether the cell should be rendered with the underlined text
    /// attribute.
    #[must_use]
    pub fn underline(&self) -> bool {
        self.attrs.underline()
    }

    /// Returns whether the cell should be rendered with the inverse text
    /// attribute.
    #[must_use]
    pub fn inverse(&self) -> bool {
        self.attrs.inverse()
    }
}
