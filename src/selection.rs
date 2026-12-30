use std::collections::BTreeSet;

/// Which tasks are selected. Works on the ids as they're listed, so nothing out of sight is ever among them for long.
#[derive(Default)]
pub struct Selection {
    ids: BTreeSet<usize>,
    /// Where the arrow keys go on from, and where a range starts.
    at: Option<usize>,
    anchor: Option<usize>,
}

impl Selection {
    pub fn contains(&self, id: usize) -> bool {
        self.ids.contains(&id)
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// The one that's selected, when it's just one.
    pub fn single(&self) -> Option<usize> {
        self.ids.first().copied().filter(|_| self.ids.len() == 1)
    }

    /// The one that was selected last.
    pub fn at(&self) -> Option<usize> {
        self.at.filter(|id| self.contains(*id)).or(self.ids.first().copied())
    }

    pub fn ids(&self) -> &BTreeSet<usize> {
        &self.ids
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn only(&mut self, id: usize) {
        *self = Self { ids: [id].into(), at: Some(id), anchor: Some(id) };
    }

    pub fn all(&mut self, order: &[usize]) {
        self.ids = order.iter().copied().collect();
        self.anchor = order.first().copied();
        self.at = order.last().copied();
    }

    pub fn click(&mut self, id: usize, ctrl: bool, shift: bool, order: &[usize]) {
        let place = |id: Option<usize>| order.iter().position(|o| Some(*o) == id);
        if shift && let (Some(from), Some(to)) = (place(self.anchor), place(Some(id))) {
            if !ctrl {
                self.ids.clear();
            }
            self.ids.extend(&order[from.min(to)..=from.max(to)]);
            self.at = Some(id);
        } else if ctrl {
            if !self.ids.remove(&id) {
                self.ids.insert(id);
            }
            self.at = Some(id);
            self.anchor = Some(id);
        } else {
            self.only(id);
        }
    }

    /// One up or down from where it was. Gives back which row that is.
    pub fn step(&mut self, by: isize, shift: bool, order: &[usize]) -> Option<usize> {
        let last = order.len().checked_sub(1)?;
        let from = order.iter().position(|o| Some(*o) == self.at);
        let to = from.map_or(0, |i| i.saturating_add_signed(by).min(last));
        self.click(order[to], false, shift, order);
        Some(to)
    }

    /// What a frame drawn over the list takes in, `from` being the row it was started at.
    pub fn frame(&mut self, kept: &BTreeSet<usize>, rows: &[usize], from_end: bool) {
        self.ids = kept.iter().chain(rows).copied().collect();
        let (first, last) = (rows.first().copied(), rows.last().copied());
        (self.anchor, self.at) = if from_end { (last, first) } else { (first, last) };
    }

    /// Leaves out what isn't listed any more.
    pub fn keep(&mut self, order: &[usize]) {
        if self.ids.is_empty() {
            return;
        }
        self.ids = order.iter().copied().filter(|id| self.ids.contains(id)).collect();
        self.anchor = self.anchor.filter(|id| order.contains(id));
        self.at = self.at.filter(|id| order.contains(id)).or(self.anchor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDER: [usize; 5] = [7, 3, 9, 1, 4];

    fn ids(s: &Selection) -> Vec<usize> {
        ORDER.into_iter().filter(|id| s.contains(*id)).collect()
    }

    #[test]
    fn clicks() {
        let mut s = Selection::default();
        s.click(3, false, true, &ORDER);
        assert_eq!((ids(&s), s.single()), (vec![3], Some(3)));
        s.click(1, false, true, &ORDER);
        assert_eq!((ids(&s), s.single(), s.at()), (vec![3, 9, 1], None, Some(1)));
        s.click(7, false, true, &ORDER);
        assert_eq!(ids(&s), [7, 3]);
        s.click(4, true, false, &ORDER);
        assert_eq!(ids(&s), [7, 3, 4]);
        s.click(1, true, true, &ORDER);
        assert_eq!(ids(&s), [7, 3, 1, 4]);
        s.click(4, true, false, &ORDER);
        assert_eq!(ids(&s), [7, 3, 1]);
        assert!(s.at().is_some_and(|id| s.contains(id)));
        s.click(9, false, false, &ORDER);
        assert_eq!(ids(&s), [9]);
        s.click(9, true, false, &ORDER);
        assert!(s.is_empty() && s.at().is_none());
    }

    #[test]
    fn keys() {
        let mut s = Selection::default();
        assert_eq!(s.step(1, false, &[]), None);
        assert_eq!(s.step(-1, false, &ORDER), Some(0));
        s.step(1, true, &ORDER);
        assert_eq!(s.step(1, true, &ORDER), Some(2));
        assert_eq!(ids(&s), [7, 3, 9]);
        s.step(-1, true, &ORDER);
        assert_eq!(ids(&s), [7, 3]);
        s.all(&ORDER);
        assert_eq!((s.len(), s.step(1, false, &ORDER)), (5, Some(4)));
        assert_eq!(s.single(), Some(4));
    }

    #[test]
    fn whats_gone_is_left_out() {
        let mut s = Selection::default();
        s.all(&ORDER);
        s.keep(&[3, 1]);
        assert_eq!(ids(&s), [3, 1]);
        s.click(1, false, true, &[3, 1]);
        assert_eq!(ids(&s), [1]);
        s.only(9);
        s.click(4, false, true, &ORDER);
        s.keep(&[7, 3, 9, 1]);
        s.step(1, true, &[7, 3, 9, 1]);
        assert_eq!(ids(&s), [9, 1]);
        s.keep(&[3]);
        assert!(s.is_empty() && s.at().is_none());
    }

    #[test]
    fn frames() {
        let mut s = Selection::default();
        s.frame(&[4].into(), &[3, 9], true);
        assert_eq!((ids(&s), s.at()), (vec![3, 9, 4], Some(3)));
        s.click(1, false, true, &ORDER);
        assert_eq!(ids(&s), [9, 1]);
        s.frame(&BTreeSet::new(), &[], false);
        assert!(s.is_empty());
    }
}
