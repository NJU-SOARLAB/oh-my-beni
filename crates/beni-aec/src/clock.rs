use std::collections::VecDeque;

/// Maps browser sample indices to the playback sample clock using the minimum
/// observed arrival offset over a rolling ten-second window.
#[derive(Default)]
pub struct MicClock {
    last: Option<(u32, u32)>,
    count: i64,
    minima: VecDeque<(i64, i64)>,
}
impl MicClock {
    pub fn map(
        &mut self,
        seq: u32,
        n0: u32,
        received: i64,
        discontinuous: bool,
    ) -> (i64, bool, f32) {
        let gap = discontinuous
            || self
                .last
                .is_some_and(|(s, n)| s.wrapping_add(1) != seq || n.wrapping_add(320) != n0);
        if gap {
            self.minima.clear();
        }
        self.count += self.last.map_or(0, |(_, n)| i64::from(n0.wrapping_sub(n)));
        self.last = Some((seq, n0));
        let offset = received - 320 - self.count;
        while self
            .minima
            .front()
            .is_some_and(|(n, _)| self.count - n >= 160000)
        {
            self.minima.pop_front();
        }
        while self.minima.back().is_some_and(|(_, t)| *t >= offset) {
            self.minima.pop_back();
        }
        self.minima.push_back((self.count, offset));
        let base = self.minima[0].1;
        (self.count + base, gap, (offset - base) as f32 / 16.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrap_jitter_and_drop() {
        let mut c = MicClock::default();
        assert_eq!(
            c.map(u32::MAX, u32::MAX - 319, 1320, false),
            (1000, false, 0.)
        );
        assert_eq!(c.map(0, 0, 2120, false), (1320, false, 30.));
        assert_eq!(c.map(2, 640, 2540, false), (2220, true, 0.));
    }
}
