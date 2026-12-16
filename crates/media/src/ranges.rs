//! `TimeRanges`: tramos de tiempo normalizados (ordenados, sin solapes ni vacios).

/// Tramos maximos que se conservan; los mas antiguos se funden.
const MAX_RANGES: usize = 64;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimeRanges(Vec<(f64, f64)>);

impl TimeRanges {
    pub fn new() -> TimeRanges {
        TimeRanges(Vec::new())
    }

    pub fn from_pairs(pairs: impl IntoIterator<Item = (f64, f64)>) -> TimeRanges {
        let mut r = TimeRanges::new();
        for (a, b) in pairs {
            r.add(a, b);
        }
        r
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn start(&self, i: usize) -> Option<f64> {
        self.0.get(i).map(|r| r.0)
    }

    pub fn end(&self, i: usize) -> Option<f64> {
        self.0.get(i).map(|r| r.1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.0.iter().copied()
    }

    /// Anade `[start, end]`, fundiendolo con los tramos que toque.
    pub fn add(&mut self, start: f64, end: f64) {
        if !(start.is_finite() && end.is_finite()) || end < start || start < 0.0 {
            return;
        }
        let (mut s, mut e) = (start, end);
        self.0.retain(|&(a, b)| {
            if b < s || a > e {
                true
            } else {
                s = s.min(a);
                e = e.max(b);
                false
            }
        });
        let at = self.0.partition_point(|r| r.0 < s);
        self.0.insert(at, (s, e));
        while self.0.len() > MAX_RANGES {
            let b = self.0.remove(1).1;
            self.0[0].1 = b;
        }
    }

    pub fn contains(&self, t: f64) -> bool {
        self.0.iter().any(|&(a, b)| a <= t && t <= b)
    }

    /// Fin del tramo que contiene `t`.
    pub fn end_of(&self, t: f64) -> Option<f64> {
        self.0.iter().find(|&&(a, b)| a <= t && t <= b).map(|r| r.1)
    }

    /// Punto de los tramos mas cercano a `t`.
    pub fn nearest(&self, t: f64) -> Option<f64> {
        self.0.iter().map(|&(a, b)| t.clamp(a, b)).min_by(|x, y| (x - t).abs().total_cmp(&(y - t).abs()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_and_sorts() {
        let mut r = TimeRanges::new();
        r.add(5.0, 6.0);
        r.add(1.0, 2.0);
        r.add(2.0, 3.0);
        assert_eq!(r.iter().collect::<Vec<_>>(), vec![(1.0, 3.0), (5.0, 6.0)]);
        r.add(2.5, 5.5);
        assert_eq!(r.iter().collect::<Vec<_>>(), vec![(1.0, 6.0)]);
        r.add(f64::NAN, 3.0);
        r.add(9.0, 8.0);
        r.add(-1.0, 0.5);
        assert_eq!(r.len(), 1);
        assert!(r.contains(1.0) && r.contains(6.0) && !r.contains(6.1));
        assert_eq!(r.end_of(2.0), Some(6.0));
        assert_eq!(r.nearest(9.0), Some(6.0));
        assert_eq!(TimeRanges::new().nearest(1.0), None);
    }

    #[test]
    fn bounded() {
        let mut r = TimeRanges::new();
        for i in 0..1000 {
            r.add(f64::from(i) * 2.0, f64::from(i) * 2.0 + 1.0);
        }
        assert!(r.len() <= MAX_RANGES);
        assert_eq!(r.end(r.len() - 1), Some(1999.0));
    }
}
