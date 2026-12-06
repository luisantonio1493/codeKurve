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
}

/// A store page as a [`Page`]: `truncated` when rows remain past this page.
pub(super) fn page_of<T>(paged: Paged<T>, offset: usize) -> Page<T> {
    let truncated = paged.total > offset + paged.rows.len();
    Page {
        rows: paged.rows,
        total: paged.total,
        truncated,
    }
}
