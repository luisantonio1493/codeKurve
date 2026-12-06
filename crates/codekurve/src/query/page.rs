//! The paginated result shape shared by every list query.

use codekurve_store::repo::Paged;

/// A page of results plus the total row count before truncation.
pub struct Page<T> {
    /// Rows in this page.
    pub rows: Vec<T>,
    /// Total matching rows before truncation.
    pub total: usize,
    /// True when more rows matched than this page returns.
    pub truncated: bool,
    /// The `offset` that fetches the next page, when there is one.
    pub next_offset: Option<usize>,
    /// The `offset` this page starts at.
    pub offset: usize,
}

/// A store page as a [`Page`]: `truncated` when rows remain past this page.
pub(super) fn page_of<T>(paged: Paged<T>, offset: usize) -> Page<T> {
    let end = offset + paged.rows.len();
    let truncated = paged.total > end;
    Page {
        rows: paged.rows,
        total: paged.total,
        truncated,
        next_offset: truncated.then_some(end),
        offset,
    }
}
