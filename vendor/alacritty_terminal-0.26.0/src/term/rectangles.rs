use super::*;

struct Area {
    rows: Range<usize>,
    columns: Range<Column>,
}

fn changes_text(old: &Cell, new: &Cell) -> bool {
    // Rectangle operations preserve the destination's wrap.
    !old.matches_output(
        new.c,
        new.zerowidth().unwrap_or_default(),
        new.flags | (old.flags & Flags::WRAPLINE),
    )
}

impl<T: EventListener> Term<T> {
    fn rect_limits(&self) -> Area {
        if self.mode.contains(TermMode::ORIGIN) {
            Area {
                rows: self.scroll_region.start.0 as usize..self.scroll_region.end.0 as usize,
                columns: self.horizontal_region(),
            }
        } else {
            Area {
                rows: 0..self.screen_lines(),
                columns: Column(0)..Column(self.columns()),
            }
        }
    }

    fn resolve_rect(&self, area: ansi::Rectangle) -> Option<Area> {
        let bounds = self.rect_limits();
        let coordinate = |value: u16, default: usize, start: usize, end: usize| {
            let relative = if value == 0 { default } else { value as usize };
            (start + relative - 1).min(end - 1)
        };
        let top = coordinate(area.top, 1, bounds.rows.start, bounds.rows.end);
        let left = coordinate(area.left, 1, bounds.columns.start.0, bounds.columns.end.0);
        let bottom = coordinate(
            area.bottom,
            bounds.rows.len(),
            bounds.rows.start,
            bounds.rows.end,
        );
        let right = coordinate(
            area.right,
            bounds.columns.end.0 - bounds.columns.start.0,
            bounds.columns.start.0,
            bounds.columns.end.0,
        );
        (top <= bottom && left <= right).then_some(Area {
            rows: top..bottom + 1,
            columns: Column(left)..Column(right + 1),
        })
    }

    pub(super) fn mark_rect(&mut self, area: ansi::Rectangle, attributes: &[u16], reverse: bool) {
        let Some(area) = self.resolve_rect(area) else {
            return;
        };
        let exact = self.attribute_extent == 2;
        let last_row = area.rows.end - 1;
        let columns = self.columns();
        for row in area.rows.clone() {
            let left = if exact || row == area.rows.start {
                area.columns.start.0
            } else {
                0
            };
            let right = if exact || row == last_row {
                area.columns.end.0
            } else {
                columns
            };
            let cells = self.grid.row_mut_unobserved(Line(row as i32));
            for cell in &mut cells[Column(left)..Column(right)] {
                if !exact && !cell.flags.contains(Flags::DRAWN) {
                    continue;
                }
                if exact {
                    if !cell.flags.contains(Flags::DRAWN) {
                        cell.c = ' ';
                    }
                    cell.flags.insert(Flags::DRAWN);
                }
                for attribute in attributes {
                    let flag = match attribute {
                        0 => Flags::BOLD | Flags::ALL_UNDERLINES | Flags::BLINK | Flags::INVERSE,
                        1 | 22 => Flags::BOLD,
                        4 | 24 => Flags::ALL_UNDERLINES,
                        5 | 25 => Flags::BLINK,
                        7 | 27 => Flags::INVERSE,
                        8 | 28 => Flags::HIDDEN,
                        _ => continue,
                    };
                    if reverse {
                        if *attribute >= 22 {
                            continue;
                        }
                        if *attribute == 4 {
                            let underline = !cell.flags.intersects(Flags::ALL_UNDERLINES);
                            cell.flags.remove(Flags::ALL_UNDERLINES);
                            cell.flags.set(Flags::UNDERLINE, underline);
                        } else if *attribute == 0 {
                            cell.flags
                                .toggle(Flags::BOLD | Flags::BLINK | Flags::INVERSE);
                            let underline = !cell.flags.intersects(Flags::ALL_UNDERLINES);
                            cell.flags.remove(Flags::ALL_UNDERLINES);
                            cell.flags.set(Flags::UNDERLINE, underline);
                        } else {
                            cell.flags.toggle(flag);
                        }
                    } else if *attribute == 0 || *attribute >= 22 {
                        cell.flags.remove(flag);
                    } else if *attribute == 4 {
                        cell.flags.remove(Flags::ALL_UNDERLINES);
                        cell.flags.insert(Flags::UNDERLINE);
                    } else {
                        cell.flags.insert(flag);
                    }
                }
            }
        }
        self.mark_fully_damaged();
    }

    fn invalidate_rect_selection(&mut self, area: &Area) {
        self.selection = self.selection.take().filter(|selection| {
            self.selection_outside_region(
                selection,
                Line(area.rows.start as i32),
                Line(area.rows.end as i32),
                &area.columns,
            )
        });
    }

    fn rect_blank(cell: &Cell) -> Cell {
        let mut blank = Cell {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags,
            ..Cell::default()
        };
        blank.flags.remove(
            Flags::WIDE_CHAR
                | Flags::WIDE_CHAR_SPACER
                | Flags::LEADING_WIDE_CHAR_SPACER
                | Flags::PARTIAL_WRAPLINE
                | Flags::COMPLETED_OUTPUT
                | Flags::COMMAND_ECHO,
        );
        blank.set_underline_color(cell.underline_color());
        blank
    }

    pub(super) fn fill_rect(&mut self, area: ansi::Rectangle, character: char) {
        let Some(area) = self.resolve_rect(area) else {
            return;
        };
        self.invalidate_rect_selection(&area);
        let mut cell = self.grid.cursor.template.clone();
        cell.c = self.grid.cursor.charsets[self.active_charset].map(character);
        cell.flags.insert(Flags::DRAWN);
        cell.flags.remove(
            Flags::WIDE_CHAR
                | Flags::WIDE_CHAR_SPACER
                | Flags::LEADING_WIDE_CHAR_SPACER
                | Flags::WRAPLINE
                | Flags::PARTIAL_WRAPLINE,
        );
        for row in area.rows {
            self.write_rect_row(
                Line(row as i32),
                area.columns.clone(),
                std::slice::from_ref(&cell),
            );
        }
        self.mark_fully_damaged();
    }

    fn write_rect_row(&mut self, line: Line, columns: Range<Column>, source: &[Cell]) {
        let revision = self.grid.revision();
        let partial = self.horizontal_region().end - 1;
        let last = self.last_column();
        let partial_wrap = self.grid[line][partial]
            .flags
            .contains(Flags::PARTIAL_WRAPLINE);
        self.clear_linked_leading_wide_spacer(line, columns.start, false);
        let wrap = self.grid[line][last].flags.contains(Flags::WRAPLINE);
        let whole = self.whole_glyphs(line, columns.clone());
        let track = self.grid.tracks_output();
        let mut blank = Cell::from(self.grid.cursor.template.bg);
        blank.flags.insert(Flags::DRAWN);
        let mut row = self.grid.row_mut_unobserved(line);
        let mut run = None;
        if track {
            for i in whole.start.0..whole.end.0 {
                let col = Column(i);
                let mut cell = if !columns.contains(&col) {
                    blank.clone()
                } else if let [fill] = source {
                    fill.clone()
                } else {
                    source[i - columns.start.0].clone()
                };
                if changes_text(&row[col], &cell) {
                    if run.is_none() {
                        row = &mut self.grid[line];
                        run = Some(col);
                    }
                } else {
                    cell.flags |= row[col].flags & Flags::COMPLETED_OUTPUT;
                    if let Some(start) = run.take() {
                        self.grid.record_edit(line, start..col, 0);
                        row = self.grid.row_mut_unobserved(line);
                    }
                }
                row[col] = cell;
            }
        } else {
            if whole != columns {
                row[whole.start..columns.start].fill(blank.clone());
                row[columns.end..whole.end].fill(blank);
            }
            if let [fill] = source {
                row[columns].fill(fill.clone());
            } else {
                row[columns].clone_from_slice(source);
            }
        }
        row[last].flags.set(Flags::WRAPLINE, wrap);
        row[partial]
            .flags
            .set(Flags::PARTIAL_WRAPLINE, partial_wrap);
        if track {
            let edit = run.unwrap_or(whole.end)..whole.end;
            let blank = |cell: &Cell| cell.c == ' ' && cell.is_output_blank();
            if source.iter().all(blank) {
                self.record_erased_cells(line, edit, revision, run.is_some());
            } else if run.is_some() {
                let row = &self.grid[line];
                // Text in the edited cells decides this without measuring the row.
                let mut length = row.output_length_before(edit.end, Column(0)..edit.start);
                if length <= edit.start {
                    length = row.output_length();
                }
                self.record_changed_cells(line, edit, 0, length);
            }
        }
    }

    pub(super) fn erase_rect(&mut self, area: ansi::Rectangle, selective: bool) {
        let Some(area) = self.resolve_rect(area) else {
            return;
        };
        self.invalidate_rect_selection(&area);
        let mut blank = Cell::from(self.grid.cursor.template.bg);
        blank.flags.insert(Flags::DRAWN);
        let respect = self.protection_mode == ProtectionMode::Dec;
        let partial_column = self.horizontal_region().end - 1;
        for row in area.rows {
            let line = Line(row as i32);
            if !selective {
                self.write_rect_row(line, area.columns.clone(), std::slice::from_ref(&blank));
                continue;
            }
            let revision = self.grid.revision();
            let partial_wrap = self.grid[line][partial_column]
                .flags
                .contains(Flags::PARTIAL_WRAPLINE);
            self.clear_linked_leading_wide_spacer(line, area.columns.start, respect);
            let track = self.grid.tracks_output();
            let mut changed = false;
            let mut cells = self.grid.row_mut_unobserved(line);
            let mut start = area.columns.start.0;
            let mut end = area.columns.end.0;
            if start > 0 && cells[Column(start)].flags.contains(Flags::WIDE_CHAR_SPACER) {
                start -= 1;
            }
            if end < cells.len() && cells[Column(end - 1)].flags.contains(Flags::WIDE_CHAR) {
                end += 1;
            }
            let mut run = Column(start);
            for col in start..end {
                let flags = cells[Column(col)].flags;
                let protected = flags.contains(Flags::PROTECTED)
                    || (flags.contains(Flags::WIDE_CHAR)
                        && col + 1 < cells.len()
                        && cells[Column(col + 1)].flags.contains(Flags::PROTECTED))
                    || (flags.contains(Flags::WIDE_CHAR_SPACER)
                        && col > 0
                        && cells[Column(col - 1)].flags.contains(Flags::PROTECTED));
                if respect && protected {
                    if changed {
                        self.grid.record_edit(line, run..Column(col), 0);
                        cells = self.grid.row_mut_unobserved(line);
                        changed = false;
                    }
                    run = Column(col + 1);
                    continue;
                }
                let wrap = flags.contains(Flags::WRAPLINE);
                let mut blank = Self::rect_blank(&cells[Column(col)]);
                blank.flags.insert(Flags::DRAWN);
                blank.flags.set(Flags::WRAPLINE, wrap);
                if track {
                    if !changes_text(&cells[Column(col)], &blank) {
                        blank.flags |= flags & Flags::COMPLETED_OUTPUT;
                    } else if !changed {
                        cells = &mut self.grid[line];
                        changed = true;
                    }
                }
                cells[Column(col)] = blank;
            }
            cells[partial_column]
                .flags
                .set(Flags::PARTIAL_WRAPLINE, partial_wrap);
            if track {
                self.record_erased_cells(line, run..Column(end), revision, changed);
            }
        }
        self.mark_fully_damaged();
    }

    pub(super) fn copy_rect(&mut self, source: ansi::Rectangle, top: u16, left: u16) {
        let Some(source) = self.resolve_rect(source) else {
            return;
        };
        let Some(destination) = self.resolve_rect(ansi::Rectangle {
            top,
            left,
            ..ansi::Rectangle::default()
        }) else {
            return;
        };
        let height = source.rows.len().min(destination.rows.len());
        let width = (source.columns.end.0 - source.columns.start.0)
            .min(destination.columns.end.0 - destination.columns.start.0);
        self.invalidate_rect_selection(&Area {
            rows: destination.rows.start..destination.rows.start + height,
            columns: destination.columns.start..destination.columns.start + width,
        });
        // Snapshot before writing, so overlapping source and destination are independent.
        let snapshot: Vec<_> = source
            .rows
            .take(height)
            .map(|row| {
                let mut cells = self.grid[Line(row as i32)]
                    [source.columns.start..source.columns.start + width]
                    .to_vec();
                if cells[0].flags.contains(Flags::WIDE_CHAR_SPACER) {
                    cells[0] = Self::rect_blank(&cells[0]);
                }
                if cells[width - 1].flags.contains(Flags::WIDE_CHAR) {
                    cells[width - 1] = Self::rect_blank(&cells[width - 1]);
                }
                // A copy keeps the destination's wrap and completion state.
                for cell in &mut cells {
                    cell.flags.insert(Flags::DRAWN);
                    cell.flags.remove(
                        Flags::WRAPLINE
                            | Flags::LEADING_WIDE_CHAR_SPACER
                            | Flags::PARTIAL_WRAPLINE
                            | Flags::COMPLETED_OUTPUT
                            | Flags::COMMAND_ECHO,
                    );
                }
                cells
            })
            .collect();
        let columns = destination.columns.start..destination.columns.start + width;
        for (offset, cells) in snapshot.into_iter().enumerate() {
            let line = Line((destination.rows.start + offset) as i32);
            self.write_rect_row(line, columns.clone(), &cells);
        }
        self.mark_fully_damaged();
    }
}
