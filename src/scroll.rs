//! Scroll position for a list whose length and height change between frames.

#[derive(Debug, Default)]
pub struct Scroll {
    offset: usize,
    page: usize,
}

impl Scroll {
    pub fn up(&mut self, rows: usize) {
        self.offset = self.offset.saturating_sub(rows);
    }

    pub fn down(&mut self, rows: usize) {
        self.offset = self.offset.saturating_add(rows);
    }

    pub fn page_up(&mut self) {
        self.up(self.page.max(1));
    }

    pub fn page_down(&mut self) {
        self.down(self.page.max(1));
    }

    pub fn home(&mut self) {
        self.offset = 0;
    }

    pub fn end(&mut self) {
        self.offset = usize::MAX;
    }

    /// Clamp to `total` rows with `page` visible and return the first row.
    pub fn fit(&mut self, total: usize, page: usize) -> usize {
        self.page = page;
        self.offset = self.offset.min(total.saturating_sub(page));
        self.offset
    }
}

#[cfg(test)]
mod tests {
    use super::Scroll;

    #[test]
    fn scrolling_stops_at_both_ends() {
        let mut scroll = Scroll::default();
        scroll.up(1);
        assert_eq!(scroll.fit(30, 10), 0);
        scroll.end();
        assert_eq!(scroll.fit(30, 10), 20);
        scroll.down(5);
        assert_eq!(scroll.fit(30, 10), 20);
        scroll.up(1);
        assert_eq!(scroll.fit(30, 10), 19);
        scroll.home();
        assert_eq!(scroll.fit(30, 10), 0);
    }

    #[test]
    fn paging_moves_by_the_visible_height() {
        let mut scroll = Scroll::default();
        scroll.fit(30, 10);
        scroll.page_down();
        assert_eq!(scroll.fit(30, 10), 10);
        scroll.page_up();
        assert_eq!(scroll.fit(30, 10), 0);
    }

    #[test]
    fn shrinking_lists_pull_the_offset_back() {
        let mut scroll = Scroll::default();
        scroll.end();
        scroll.fit(30, 10);
        assert_eq!(scroll.fit(12, 10), 2);
        assert_eq!(scroll.fit(5, 10), 0);
    }
}
