use gpui::{px, Pixels, ShapedLine};
use review_buddy_core::{
    diff::layout::{DiffLayout, DiffLayoutOptions, LayoutRow, RowKind},
    CodeAnchor, DiffSide, LineKind,
};
use std::ops::Range;

/// The search is a projection of the store layout, not another diff. Keep one
/// entry per visible file so even a million code rows need no per-row index.
#[derive(Default)]
pub(super) struct VisibleRows {
    files: Vec<FileRange>,
    len: usize,
}

struct FileRange {
    file: usize,
    layout: Range<usize>,
    start: usize,
}

impl VisibleRows {
    pub fn new(layout: &DiffLayout, query: &str) -> Self {
        let query = query.to_lowercase();
        let mut visible = Self::default();
        for (file, diff) in layout.diff.files.iter().enumerate() {
            if layout.file_header_row(file).is_none()
                || (!query.is_empty() && !diff.path().to_lowercase().contains(&query))
            {
                continue;
            }
            let range = layout.row_range_for_file(file);
            visible.files.push(FileRange {
                file,
                layout: range.clone(),
                start: visible.len,
            });
            visible.len += range.len();
        }
        visible
    }

    pub fn len(&self) -> usize {
        self.len
    }
    pub fn file_count(&self) -> usize {
        self.files.len()
    }
    pub fn file_at(&self, rank: usize) -> Option<usize> {
        Some(self.files.get(rank)?.file)
    }
    pub fn rank(&self, file: usize) -> Option<usize> {
        self.files.binary_search_by_key(&file, |f| f.file).ok()
    }
    pub fn file_start(&self, file: usize) -> Option<usize> {
        Some(self.files[self.rank(file)?].start)
    }
    pub fn row(&self, index: usize) -> Option<usize> {
        if index >= self.len {
            return None;
        }
        let f = &self.files[self
            .files
            .partition_point(|f| f.start <= index)
            .checked_sub(1)?];
        Some(f.layout.start + index - f.start)
    }
    pub fn index(&self, file: usize, layout_row: usize) -> Option<usize> {
        let f = &self.files[self.rank(file)?];
        f.layout
            .contains(&layout_row)
            .then(|| f.start + layout_row - f.layout.start)
    }
    pub fn at_or_after(&self, layout_row: usize) -> Option<usize> {
        let f = self
            .files
            .get(self.files.partition_point(|f| f.layout.end <= layout_row))?;
        Some(f.start + layout_row.saturating_sub(f.layout.start))
    }
}

/// A line number is always from one specific side, including expanded context.
pub(super) fn line_number(layout: &DiffLayout, row: LayoutRow, side: DiffSide) -> Option<i64> {
    let a = match row.kind {
        RowKind::Expanded => return positive(if side == DiffSide::Left { row.b } else { row.a }),
        RowKind::Line => row.a,
        RowKind::Pair => {
            if side == DiffSide::Left {
                row.a
            } else {
                row.b
            }
        }
        _ => return None,
    };
    let line = layout.diff.files[row.file as usize]
        .lines
        .get(usize::try_from(a).ok()?)?;
    (line.kind != LineKind::NoNewline)
        .then(|| positive(line.line_number(side)))
        .flatten()
}

fn positive(n: i32) -> Option<i64> {
    (n > 0).then_some(i64::from(n))
}

pub(super) struct ReadingPosition {
    path: String,
    key: RowKey,
    offset: Pixels,
}

enum RowKey {
    Line(DiffSide, i64),
    Block(String),
    Structural(RowKind, i32, Option<i64>),
}

impl ReadingPosition {
    pub fn at(layout: &DiffLayout, row: LayoutRow, offset: Pixels) -> Self {
        let file = row.file as usize;
        let diff = &layout.diff.files[file];
        let line = [DiffSide::Right, DiffSide::Left]
            .into_iter()
            .find_map(|side| line_number(layout, row, side).map(|n| RowKey::Line(side, n)));
        let key = line.unwrap_or_else(|| {
            if row.kind == RowKind::Block {
                RowKey::Block(layout.blocks[row.a as usize].id.clone())
            } else {
                let revealed_line = match row.kind {
                    RowKind::HunkHeader => {
                        let h = row.a as usize;
                        let expanded = layout.options.expanded_above
                            .get(&DiffLayoutOptions::key(file, h)).copied().unwrap_or(0);
                        Some(i64::from(diff.hunks[h].new_first()) - expanded - i64::from(row.b))
                    }
                    RowKind::ExpandFooter => diff.hunks.last()
                        .map(|hunk| i64::from(hunk.new_end()) + i64::from(row.b)),
                    _ => None,
                };
                RowKey::Structural(row.kind, row.a, revealed_line)
            }
        });
        Self {
            path: diff.path().to_owned(),
            key,
            offset,
        }
    }

    pub fn restore(
        &self,
        layout: &DiffLayout,
        rows: &VisibleRows,
        height: Pixels,
    ) -> Option<(usize, Pixels)> {
        let f = layout.diff.file_index(&self.path)?;
        let header = rows.file_start(f)?;
        let target = match &self.key {
            RowKey::Line(side, n) => layout.row(f, *side, *n),
            RowKey::Block(id) => layout.row_range_for_file(f).find(|&r| {
                let row = layout.rows[r];
                row.kind == RowKind::Block && layout.blocks[row.a as usize].id == *id
            }),
            RowKey::Structural(RowKind::FileHeader, _, _) => return Some((header, px(0.))),
            RowKey::Structural(kind, a, revealed_line) => layout.row_range_for_file(f)
                .find(|&r| {
                    let row = layout.rows[r];
                    row.kind == *kind && row.a == *a
                })
                // Once the last hidden lines are revealed, the gap row is gone.
                // Keep reading at those lines instead of jumping to the file header.
                .or_else(|| revealed_line.and_then(|n| {
                    layout.row(f, DiffSide::Right, n).or_else(|| {
                        if *kind == RowKind::ExpandFooter {
                            layout.row(f, DiffSide::Right, n - 1)
                        } else {
                            None
                        }
                    })
                })),
        };
        let row = target.and_then(|r| rows.index(f, r));
        Some((
            row.unwrap_or(header),
            row.map_or(px(0.), |_| self.offset.min(height - px(1.))),
        ))
    }
}

pub(super) fn visible_anchor(
    layout: &DiffLayout,
    rows: &VisibleRows,
    anchor: CodeAnchor,
) -> Option<CodeAnchor> {
    let file = layout.diff.file_index(&anchor.path)?;
    rows.file_start(file)?;
    layout.row(file, anchor.side, anchor.start_line)?;
    layout.row(file, anchor.side, anchor.end_line)?;
    Some(anchor)
}

/// Both painting and hit-testing use the shaped display string. Map display
/// byte offsets back to the original bytes so tabs and multibyte text survive.
pub(super) struct DisplayLine {
    pub text: String,
    tabs: Vec<usize>,
}

impl DisplayLine {
    pub fn new(source: &str) -> Self {
        Self {
            text: source.replace('\t', "    ").replace(['\n', '\r'], " "),
            tabs: source.match_indices('\t').map(|(i, _)| i).collect(),
        }
    }

    pub fn display_byte(&self, source_byte: usize) -> usize {
        source_byte + 3 * self.tabs.partition_point(|&tab| tab < source_byte)
    }

    pub fn source_byte(&self, display_byte: usize) -> usize {
        let i = self
            .tabs
            .iter()
            .enumerate()
            .take_while(|(i, tab)| **tab + 3 * i < display_byte)
            .count();
        if let Some((j, tab)) = i.checked_sub(1).map(|j| (j, self.tabs[j])) {
            let start = tab + 3 * j;
            if display_byte < start + 4 {
                return tab + usize::from(display_byte - start >= 2);
            }
        }
        display_byte - 3 * i
    }

    pub fn hit(&self, shaped: &ShapedLine, x: Pixels, left: Pixels, pan: Pixels) -> usize {
        let index = shaped.closest_index_for_x(x - left + pan);
        self.source_byte(index.min(self.text.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use review_buddy_core::{
        diff::{
            layout::{DiffLayoutOptions, DiffViewMode},
            parser::UnifiedDiffParser,
        },
        support::synthetic::{Shape, SyntheticDiff},
    };
    use std::sync::Arc;

    #[test]
    fn small_fixture_projects_search_and_owner_visibility_together() {
        let diff = Arc::new(UnifiedDiffParser::parse(&SyntheticDiff::make(Shape::SMALL)));
        let f = diff
            .file_index("Sources/Module0/Feature1/File1.swift")
            .unwrap();
        let other = diff
            .file_index("Sources/Module0/Feature10/File10.swift")
            .unwrap();
        let mut options = DiffLayoutOptions::default();
        options.hidden_files.insert(f);
        let layout = DiffLayout::new(diff, options);
        let rows = VisibleRows::new(&layout, "FILE1");
        assert!(rows.file_start(f).is_none());
        let index = rows.file_start(other).unwrap();
        assert_eq!(rows.row(index), layout.file_header_row(other));
        assert!(visible_anchor(
            &layout,
            &rows,
            CodeAnchor::new(
                "Sources/Module0/Feature1/File1.swift",
                DiffSide::Left,
                13,
                14
            )
        )
        .is_none());
    }

    #[test]
    fn huge_fixture_restores_exact_left_line_in_both_modes() {
        let diff = Arc::new(UnifiedDiffParser::parse(&SyntheticDiff::make(Shape::HUGE)));
        let unified = DiffLayout::new(
            diff.clone(),
            DiffLayoutOptions::with_mode(DiffViewMode::Unified),
        );
        let split = DiffLayout::new(
            diff.clone(),
            DiffLayoutOptions::with_mode(DiffViewMode::Split),
        );
        let rows = VisibleRows::new(&split, "");
        assert_eq!(rows.file_count(), 2000);
        for f in [0, 1000, 1999] {
            let code = unified.row(f, DiffSide::Left, 13).unwrap();
            let position = ReadingPosition::at(&unified, unified.rows[code], px(3.));
            let (ix, offset) = position.restore(&split, &rows, px(21.)).unwrap();
            let split_row = split.rows[rows.row(ix).unwrap()];
            assert_eq!(split_row.file as usize, f);
            assert_eq!(line_number(&split, split_row, DiffSide::Left), Some(13));
            assert_eq!(offset, px(3.));
        }
    }

    #[test]
    fn revealing_the_last_hidden_lines_preserves_the_reading_position() {
        let diff = Arc::new(UnifiedDiffParser::parse(&SyntheticDiff::make(Shape::new(1, 2, 20))));
        let hunks = &diff.files[0].hunks;
        let first_hidden_above = i64::from(hunks[0].new_end());
        let first_hidden_below = i64::from(hunks[1].new_end()) + 6;
        let mut options = DiffLayoutOptions::with_mode(DiffViewMode::Split);
        options.show_expand_footer = true;
        options.expanded_above.insert(DiffLayoutOptions::key(0, 1), 20);
        options.expanded_below.insert(0, 6);
        let before = DiffLayout::new(diff.clone(), options.clone());
        let position = |kind, a| {
            let row = before.rows.iter().find(|r| r.kind == kind && r.a == a).unwrap();
            ReadingPosition::at(&before, *row, px(2.))
        };
        let middle = position(RowKind::HunkHeader, 1);
        let bottom = position(RowKind::ExpandFooter, -1);
        options.expanded_above.insert(
            DiffLayoutOptions::key(0, 1),
            i64::from(hunks[1].new_first()) - first_hidden_above,
        );
        options.expanded_below.insert(0, 8);
        options.below_complete.insert(0);
        let after = DiffLayout::new(diff, options);
        let rows = VisibleRows::new(&after, "");
        for (saved, expected) in [(middle, first_hidden_above), (bottom, first_hidden_below)] {
            let (index, offset) = saved.restore(&after, &rows, px(21.)).unwrap();
            assert_eq!(offset, px(2.));
            let row = after.rows[rows.row(index).unwrap()];
            assert_eq!(row.kind, RowKind::Expanded);
            assert_eq!(line_number(&after, row, DiffSide::Right), Some(expected));
        }
    }

    #[test]
    fn tab_expansion_preserves_utf8_byte_anchors() {
        let source = "💡	é	中";
        let d = DisplayLine::new(source);
        assert_eq!(d.text, "💡    é    中");
        for (byte, _) in source
            .char_indices()
            .chain(std::iter::once((source.len(), ' ')))
        {
            assert_eq!(d.source_byte(d.display_byte(byte)), byte);
        }
        assert_eq!(d.source_byte(5), 4);
        assert_eq!(d.source_byte(7), 5);
    }
}
