use crate::term::BufWrite as _;

#[derive(Clone, Debug)]
pub struct Row {
    // Shorter than `cols` only in the scrollback (see `archive`); the rest are empty.
    cells: Vec<crate::Cell>,
    cols: u16,
    wrapped: bool,
    // Only populated by live_rows. Moving a row carries its text with it.
    text: Option<String>,
    // Exclusive upper bound on cells with text. A short line in a wide
    // terminal needn't read hundreds of trailing empty cells.
    used: u16,
    // Exclusive upper bound on cells that aren't as `Cell::new` makes them.
    dirty: u16,
}

impl Row {
    pub fn new(cols: u16) -> Self {
        Self {
            cells: vec![crate::Cell::new(); usize::from(cols)],
            cols,
            wrapped: false,
            text: None,
            used: 0,
            dirty: 0,
        }
    }

    fn cols(&self) -> u16 {
        self.cols
    }

    /// This row's contents for the scrollback, without the empty cells at its end. Leaves an empty row.
    pub fn archive(&mut self) -> Self {
        let kept = self.cells[..usize::from(self.dirty)]
            .iter()
            .rposition(|cell| cell != &crate::cell::BLANK)
            .map_or(0, |last| last + 1);
        let row = Self {
            cells: self.cells[..kept].iter_mut().map(std::mem::take).collect(),
            cols: self.cols,
            wrapped: self.wrapped,
            text: None,
            used: self.used,
            dirty: self.dirty,
        };
        self.wrapped = false;
        self.text = None;
        self.used = 0;
        self.dirty = 0;
        row
    }

    fn cell(&self, col: u16) -> &crate::Cell {
        self.cells.get(usize::from(col)).unwrap_or(&crate::cell::BLANK)
    }

    pub fn clear(&mut self, attrs: crate::attrs::Attrs) {
        self.text = None;
        self.used = 0;
        let default = attrs == crate::attrs::Attrs::DEFAULT;
        let end = if default { self.dirty } else { self.cols };
        self.cells[..usize::from(end)].fill(crate::Cell::blank(attrs));
        self.dirty = if default { 0 } else { self.cols };
        self.wrapped = false;
    }

    fn cells(&self) -> impl Iterator<Item = &crate::Cell> {
        self.cells
            .iter()
            .chain(std::iter::repeat(&crate::cell::BLANK))
            .take(usize::from(self.cols))
    }

    pub fn get(&self, col: u16) -> Option<&crate::Cell> {
        (col < self.cols).then(|| self.cell(col))
    }

    /// Write a character one column wide over a cell that isn't part of a wide one.
    #[inline]
    pub fn put_narrow(
        &mut self,
        col: u16,
        c: char,
        attrs: crate::attrs::Attrs,
        extra: &Option<std::sync::Arc<crate::cell::Extra>>,
    ) -> bool {
        let Some(cell) = self.cells.get_mut(usize::from(col)) else {
            return false;
        };
        if cell.is_wide() || cell.is_wide_continuation() {
            return false;
        }
        cell.put(c, false, attrs, extra.clone());
        if self.text.is_some() {
            self.text = None;
        }
        self.used = self.used.max(col + 1);
        self.dirty = self.dirty.max(col + 1);
        true
    }

    pub fn get_mut(&mut self, col: u16) -> Option<&mut crate::Cell> {
        self.text = None;
        self.used = self.used.max(col.saturating_add(1));
        self.dirty = self.dirty.max(col.saturating_add(1));
        self.cells.get_mut(usize::from(col))
    }

    pub fn insert(&mut self, i: u16, cell: crate::Cell) {
        self.text = None;
        self.used = self.used.max(i).saturating_add(1);
        self.dirty = self.dirty.max(i).saturating_add(1);
        self.cells.insert(usize::from(i), cell);
        self.cols += 1;
        self.wrapped = false;
    }

    pub fn remove(&mut self, i: u16) {
        self.clear_wide(i);
        self.cells.remove(usize::from(i));
        self.cols -= 1;
        self.wrapped = false;
    }

    pub fn erase(&mut self, i: u16, attrs: crate::attrs::Attrs) {
        let wide = self.cells[usize::from(i)].is_wide();
        self.clear_wide(i);
        self.cells[usize::from(i)].clear(attrs);
        if attrs != crate::attrs::Attrs::DEFAULT {
            self.dirty = self.dirty.max(i + 1);
        }
        if i == self.cols() - if wide { 2 } else { 1 } {
            self.wrapped = false;
        }
    }

    /// `erase` each cell from `from` up to `end`. Only the ones at the ends can be half of a character outside.
    pub fn erase_run(
        &mut self,
        from: u16,
        end: u16,
        attrs: crate::attrs::Attrs,
    ) {
        if from >= end {
            return;
        }
        self.erase(from, attrs);
        if end - from > 1 {
            self.erase(end - 1, attrs);
        }
        if end - from > 2 {
            // past `dirty` they're already as erasing to the default leaves them
            let end = if attrs == crate::attrs::Attrs::DEFAULT {
                (end - 1).min(self.dirty)
            } else {
                end - 1
            };
            if from + 1 < end {
                self.cells[usize::from(from + 1)..usize::from(end)]
                    .fill(crate::Cell::blank(attrs));
            }
        }
    }

    pub fn truncate(&mut self, len: u16) {
        self.text = None;
        self.used = self.used.min(len);
        self.dirty = self.dirty.min(len);
        self.cells.truncate(usize::from(len));
        self.cols = self.cols.min(len);
        self.wrapped = false;
        if let Some(last_cell) = self.cells.last_mut().filter(|c| c.is_wide()) {
            last_cell.clear(*last_cell.attrs());
        }
    }

    pub fn resize(&mut self, len: u16, cell: crate::Cell) {
        // Shrinking can cut off the second cell of a wide character. Don't
        // leave a leading half that would address a missing cell on erase.
        if len < self.cols {
            self.truncate(len);
            return;
        }
        self.text = None;
        if cell != crate::cell::BLANK {
            self.dirty = len;
        }
        self.used = if cell.has_contents() {
            len
        } else {
            self.used.min(len)
        };
        self.cells.resize(usize::from(len), cell);
        self.cols = len;
        self.wrapped = false;
    }

    pub fn wrap(&mut self, wrap: bool) {
        self.wrapped = wrap;
    }

    pub fn wrapped(&self) -> bool {
        self.wrapped
    }

    pub fn clear_wide(&mut self, col: u16) {
        // Also called before erasing or removing a cell.
        self.text = None;
        let cell = &self.cells[usize::from(col)];
        let other = if cell.is_wide() {
            &mut self.cells[usize::from(col + 1)]
        } else if cell.is_wide_continuation() {
            &mut self.cells[usize::from(col - 1)]
        } else {
            return;
        };
        other.clear(*other.attrs());
    }

    pub fn text(&mut self) -> &str {
        if self.text.is_none() {
            let mut text = String::new();
            self.write_contents(&mut text, 0, self.cols(), false);
            self.text = Some(text);
        }
        self.text.as_deref().unwrap()
    }

    pub fn write_contents(
        &self,
        contents: &mut String,
        start: u16,
        width: u16,
        wrapping: bool,
    ) {
        if start == 0 && width == self.cols() {
            if let Some(text) = &self.text {
                contents.push_str(text);
                if text.is_empty() && wrapping {
                    contents.push('\n');
                }
                return;
            }
        }
        let mut prev_was_wide = false;

        let mut prev_col = start;
        for (col, cell) in self
            .cells()
            .enumerate()
            .skip(usize::from(start))
            .take(usize::from(width.min(self.used.saturating_sub(start))))
        {
            if prev_was_wide {
                prev_was_wide = false;
                continue;
            }
            prev_was_wide = cell.is_wide();

            // we limit the number of cols to a u16 (see Size)
            let col: u16 = col.try_into().unwrap();
            if cell.has_contents() {
                for _ in 0..(col - prev_col) {
                    contents.push(' ');
                }
                prev_col += col - prev_col;

                contents.push_str(cell.contents());
                prev_col += if cell.is_wide() { 2 } else { 1 };
            }
        }
        if prev_col == start && wrapping {
            contents.push('\n');
        }
    }

    pub fn write_contents_formatted(
        &self,
        contents: &mut Vec<u8>,
        start: u16,
        width: u16,
        row: u16,
        wrapping: bool,
        prev_pos: Option<crate::grid::Pos>,
        prev_attrs: Option<crate::attrs::Attrs>,
    ) -> (crate::grid::Pos, crate::attrs::Attrs) {
        let mut prev_was_wide = false;
        let default_cell = &crate::cell::BLANK;

        let mut prev_pos = prev_pos.unwrap_or_else(|| {
            if wrapping {
                crate::grid::Pos {
                    row: row - 1,
                    col: self.cols(),
                }
            } else {
                crate::grid::Pos { row, col: start }
            }
        });
        let mut prev_attrs = prev_attrs.unwrap_or_default();

        let first_cell = self.cell(start);
        if wrapping && first_cell == default_cell {
            let default_attrs = default_cell.attrs();
            if &prev_attrs != default_attrs {
                default_attrs.write_escape_code_diff(contents, &prev_attrs);
                prev_attrs = *default_attrs;
            }
            contents.push(b' ');
            crate::term::Backspace.write_buf(contents);
            crate::term::EraseChar::new(1).write_buf(contents);
            prev_pos = crate::grid::Pos { row, col: 0 };
        }

        let mut erase: Option<(u16, &crate::attrs::Attrs)> = None;
        for (col, cell) in self
            .cells()
            .enumerate()
            // the first cell past `dirty` ends an erased stretch before it; the ones after that write nothing
            .take(usize::from(self.dirty) + 1)
            .skip(usize::from(start))
            .take(usize::from(width))
        {
            if prev_was_wide {
                prev_was_wide = false;
                continue;
            }
            prev_was_wide = cell.is_wide();

            // we limit the number of cols to a u16 (see Size)
            let col: u16 = col.try_into().unwrap();
            let pos = crate::grid::Pos { row, col };

            if let Some((prev_col, attrs)) = erase {
                if cell.has_contents() || cell.attrs() != attrs {
                    let new_pos = crate::grid::Pos { row, col: prev_col };
                    if wrapping
                        && prev_pos.row + 1 == new_pos.row
                        && prev_pos.col >= self.cols()
                    {
                        if new_pos.col > 0 {
                            contents.extend(
                                " ".repeat(usize::from(new_pos.col))
                                    .as_bytes(),
                            );
                        } else {
                            contents.extend(b" ");
                            crate::term::Backspace.write_buf(contents);
                        }
                    } else {
                        crate::term::MoveFromTo::new(prev_pos, new_pos)
                            .write_buf(contents);
                    }
                    prev_pos = new_pos;
                    if &prev_attrs != attrs {
                        attrs.write_escape_code_diff(contents, &prev_attrs);
                        prev_attrs = *attrs;
                    }
                    crate::term::EraseChar::new(pos.col - prev_col)
                        .write_buf(contents);
                    erase = None;
                }
            }

            if cell != default_cell {
                let attrs = cell.attrs();
                if cell.has_contents() {
                    if pos != prev_pos {
                        if !wrapping
                            || prev_pos.row + 1 != pos.row
                            || prev_pos.col
                                < self.cols() - u16::from(cell.is_wide())
                            || pos.col != 0
                        {
                            crate::term::MoveFromTo::new(prev_pos, pos)
                                .write_buf(contents);
                        }
                        prev_pos = pos;
                    }

                    if &prev_attrs != attrs {
                        attrs.write_escape_code_diff(contents, &prev_attrs);
                        prev_attrs = *attrs;
                    }

                    prev_pos.col += if cell.is_wide() { 2 } else { 1 };
                    let cell_contents = cell.contents();
                    contents.extend(cell_contents.as_bytes());
                } else if erase.is_none() {
                    erase = Some((pos.col, attrs));
                }
            }
        }
        if let Some((prev_col, attrs)) = erase {
            let new_pos = crate::grid::Pos { row, col: prev_col };
            if wrapping
                && prev_pos.row + 1 == new_pos.row
                && prev_pos.col >= self.cols()
            {
                if new_pos.col > 0 {
                    contents.extend(
                        " ".repeat(usize::from(new_pos.col)).as_bytes(),
                    );
                } else {
                    contents.extend(b" ");
                    crate::term::Backspace.write_buf(contents);
                }
            } else {
                crate::term::MoveFromTo::new(prev_pos, new_pos)
                    .write_buf(contents);
            }
            prev_pos = new_pos;
            if &prev_attrs != attrs {
                attrs.write_escape_code_diff(contents, &prev_attrs);
                prev_attrs = *attrs;
            }
            crate::term::ClearRowForward.write_buf(contents);
        }

        (prev_pos, prev_attrs)
    }

    // while it's true that most of the logic in this is identical to
    // write_contents_formatted, i can't figure out how to break out the
    // common parts without making things noticeably slower.
    pub fn write_contents_diff(
        &self,
        contents: &mut Vec<u8>,
        prev: &Self,
        start: u16,
        width: u16,
        row: u16,
        wrapping: bool,
        prev_wrapping: bool,
        mut prev_pos: crate::grid::Pos,
        mut prev_attrs: crate::attrs::Attrs,
    ) -> (crate::grid::Pos, crate::attrs::Attrs) {
        let mut prev_was_wide = false;

        let first_cell = self.cell(start);
        let prev_first_cell = prev.cell(start);
        if wrapping
            && !prev_wrapping
            && first_cell == prev_first_cell
            && prev_pos.row + 1 == row
            && prev_pos.col
                >= self.cols() - u16::from(prev_first_cell.is_wide())
        {
            let first_cell_attrs = first_cell.attrs();
            if &prev_attrs != first_cell_attrs {
                first_cell_attrs
                    .write_escape_code_diff(contents, &prev_attrs);
                prev_attrs = *first_cell_attrs;
            }
            let mut cell_contents = prev_first_cell.contents();
            let need_erase = if cell_contents.is_empty() {
                cell_contents = " ";
                true
            } else {
                false
            };
            contents.extend(cell_contents.as_bytes());
            crate::term::Backspace.write_buf(contents);
            if prev_first_cell.is_wide() {
                crate::term::Backspace.write_buf(contents);
            }
            if need_erase {
                crate::term::EraseChar::new(1).write_buf(contents);
            }
            prev_pos = crate::grid::Pos { row, col: 0 };
        }

        let mut erase: Option<(u16, &crate::attrs::Attrs)> = None;
        for (col, (cell, prev_cell)) in self
            .cells()
            .zip(prev.cells())
            .enumerate()
            .skip(usize::from(start))
            .take(usize::from(width))
        {
            if prev_was_wide {
                prev_was_wide = false;
                continue;
            }
            prev_was_wide = cell.is_wide();

            // we limit the number of cols to a u16 (see Size)
            let col: u16 = col.try_into().unwrap();
            let pos = crate::grid::Pos { row, col };

            if let Some((prev_col, attrs)) = erase {
                if cell.has_contents() || cell.attrs() != attrs {
                    let new_pos = crate::grid::Pos { row, col: prev_col };
                    if wrapping
                        && prev_pos.row + 1 == new_pos.row
                        && prev_pos.col >= self.cols()
                    {
                        if new_pos.col > 0 {
                            contents.extend(
                                " ".repeat(usize::from(new_pos.col))
                                    .as_bytes(),
                            );
                        } else {
                            contents.extend(b" ");
                            crate::term::Backspace.write_buf(contents);
                        }
                    } else {
                        crate::term::MoveFromTo::new(prev_pos, new_pos)
                            .write_buf(contents);
                    }
                    prev_pos = new_pos;
                    if &prev_attrs != attrs {
                        attrs.write_escape_code_diff(contents, &prev_attrs);
                        prev_attrs = *attrs;
                    }
                    crate::term::EraseChar::new(pos.col - prev_col)
                        .write_buf(contents);
                    erase = None;
                }
            }

            if cell != prev_cell {
                let attrs = cell.attrs();
                if cell.has_contents() {
                    if pos != prev_pos {
                        if !wrapping
                            || prev_pos.row + 1 != pos.row
                            || prev_pos.col
                                < self.cols() - u16::from(cell.is_wide())
                            || pos.col != 0
                        {
                            crate::term::MoveFromTo::new(prev_pos, pos)
                                .write_buf(contents);
                        }
                        prev_pos = pos;
                    }

                    if &prev_attrs != attrs {
                        attrs.write_escape_code_diff(contents, &prev_attrs);
                        prev_attrs = *attrs;
                    }

                    prev_pos.col += if cell.is_wide() { 2 } else { 1 };
                    contents.extend(cell.contents().as_bytes());
                } else if erase.is_none() {
                    erase = Some((pos.col, attrs));
                }
            }
        }
        if let Some((prev_col, attrs)) = erase {
            let new_pos = crate::grid::Pos { row, col: prev_col };
            if wrapping
                && prev_pos.row + 1 == new_pos.row
                && prev_pos.col >= self.cols()
            {
                if new_pos.col > 0 {
                    contents.extend(
                        " ".repeat(usize::from(new_pos.col)).as_bytes(),
                    );
                } else {
                    contents.extend(b" ");
                    crate::term::Backspace.write_buf(contents);
                }
            } else {
                crate::term::MoveFromTo::new(prev_pos, new_pos)
                    .write_buf(contents);
            }
            prev_pos = new_pos;
            if &prev_attrs != attrs {
                attrs.write_escape_code_diff(contents, &prev_attrs);
                prev_attrs = *attrs;
            }
            crate::term::ClearRowForward.write_buf(contents);
        }

        // if this row is going from wrapped to not wrapped, we need to erase
        // and redraw the last character to break wrapping. if this row is
        // wrapped, we need to redraw the last character without erasing it to
        // position the cursor after the end of the line correctly so that
        // drawing the next line can just start writing and be wrapped.
        if (!self.wrapped && prev.wrapped) || (!prev.wrapped && self.wrapped)
        {
            let end_pos = if self.cell(self.cols() - 1).is_wide_continuation()
            {
                crate::grid::Pos {
                    row,
                    col: self.cols() - 2,
                }
            } else {
                crate::grid::Pos {
                    row,
                    col: self.cols() - 1,
                }
            };
            crate::term::MoveFromTo::new(prev_pos, end_pos)
                .write_buf(contents);
            prev_pos = end_pos;
            if !self.wrapped {
                crate::term::EraseChar::new(1).write_buf(contents);
            }
            let end_cell = self.cell(end_pos.col);
            if end_cell.has_contents() {
                let attrs = end_cell.attrs();
                if &prev_attrs != attrs {
                    attrs.write_escape_code_diff(contents, &prev_attrs);
                    prev_attrs = *attrs;
                }
                contents.extend(end_cell.contents().as_bytes());
                prev_pos.col += if end_cell.is_wide() { 2 } else { 1 };
            }
        }

        (prev_pos, prev_attrs)
    }
}
