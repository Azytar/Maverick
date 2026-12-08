//! Integer vertical budgets for native rows, with no per-projection allocation.
//!
//! Client minima are soft layout constraints. We first reserve one interior
//! pixel plus the X11 borders per row, compressing gaps if needed. Feasible
//! client minima are then reserved and remaining pixels follow row weights.
//! If minima cannot fit, their demands above the hard floor are compressed
//! proportionally. If even the hard floors cannot fit, rows overflow vertically
//! with zero gaps; [`RowAllocation::overflow`] makes this unavoidable condition
//! explicit.
//!
//! Weights govern surplus above minima, rather than a water-filling search.
//! This keeps the algorithm linear, deterministic and suitable for every
//! projection. Cumulative integer boundaries distribute rounding residue
//! without repeated-resize drift. The supplied callback must be pure.

/// One row's share of a column's vertical budget.
#[derive(Debug, Clone, Copy)]
pub struct RowSpec {
    /// Relative share of the pixels remaining after client minima.
    pub weight: f32,
    /// Requested minimum interior height (zero is equivalent to one).
    pub min_height: u32,
}

impl RowSpec {
    /// A row with `weight` and a minimum interior height of `min_height`.
    pub fn new(weight: f32, min_height: u32) -> Self {
        Self { weight, min_height }
    }
}

/// Iterator of outer (border-inclusive) row heights for one column.
pub struct RowAllocation<F> {
    row: F,
    count: usize,
    next: usize,
    floor: u32,
    gap: u32,
    extra: u64,
    demand: u64,
    weight: f64,
    cumulative_demand: u64,
    cumulative_weight: f64,
    allocated_extra: u64,
    compressed: bool,
    overflow: u64,
}

/// Effective exterior client minimum. Use this same value when converting a
/// feasible projected height back into a surplus weight during local resize.
pub fn minimum_outer_height(min_height: u32, border: u32) -> u64 {
    u64::from(min_height.max(1)) + 2 * u64::from(border.min(u16::MAX as u32))
}

fn sane_weight(weight: f32) -> f64 {
    if weight.is_finite() && weight > 0.0 {
        f64::from(weight)
    } else {
        1.0
    }
}

/// Build an allocation-free iterator of outer (border-inclusive) heights.
///
/// `border` is clamped to X11's representable range. The caller projects the
/// returned outer height to an interior by subtracting twice that same border.
/// With at least one row, the heights plus `(count-1)*gap()` sum exactly to
/// `height + overflow()`. An empty column yields no heights and no gap.
/// Callback evaluation is O(n), twice per row overall, and owns no window state.
pub fn allocate_row_heights<F>(
    count: usize,
    height: u32,
    gap: u32,
    border: u32,
    row: F,
) -> RowAllocation<F>
where
    F: Fn(usize) -> RowSpec,
{
    let floor = 1 + 2 * border.min(u16::MAX as u32);
    let hard = (count as u64).saturating_mul(u64::from(floor));
    let available = u64::from(height).saturating_sub(hard);
    let gap = if count > 1 {
        u64::from(gap).min(available / (count as u64 - 1)) as u32
    } else {
        0
    };
    let extra = available.saturating_sub((count.saturating_sub(1) as u64) * u64::from(gap));
    let mut demand = 0u64;
    let mut weight = 0.0;
    for i in 0..count {
        let spec = row(i);
        demand = demand.saturating_add(u64::from(spec.min_height.max(1) - 1));
        weight += sane_weight(spec.weight);
    }
    RowAllocation {
        row,
        count,
        next: 0,
        floor,
        gap,
        extra,
        demand,
        weight,
        cumulative_demand: 0,
        cumulative_weight: 0.0,
        allocated_extra: 0,
        compressed: demand > extra,
        overflow: hard.saturating_sub(u64::from(height)),
    }
}

impl<F> RowAllocation<F> {
    /// Gap actually reserved between rows, after compression.
    pub fn gap(&self) -> u32 {
        self.gap
    }

    /// Pixels by which hard border/interior requirements exceed the budget.
    pub fn overflow(&self) -> u64 {
        self.overflow
    }

    /// Whether every client minimum fits in the budget.
    pub fn minima_satisfied(&self) -> bool {
        !self.compressed && self.overflow == 0
    }
}

impl<F: Fn(usize) -> RowSpec> Iterator for RowAllocation<F> {
    type Item = u32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next == self.count {
            return None;
        }
        let spec = (self.row)(self.next);
        self.next += 1;
        self.cumulative_demand = self
            .cumulative_demand
            .saturating_add(u64::from(spec.min_height.max(1) - 1));
        self.cumulative_weight += sane_weight(spec.weight);
        let boundary = if self.next == self.count {
            self.extra
        } else if self.compressed {
            // u128 keeps even hostile u32 minima/count products from wrapping.
            ((u128::from(self.extra) * u128::from(self.cumulative_demand))
                / u128::from(self.demand)) as u64
        } else {
            let surplus = self.extra - self.demand;
            let weighted = (surplus as f64 * self.cumulative_weight / self.weight).round();
            self.cumulative_demand + weighted.max(0.0).min(surplus as f64) as u64
        }
        .clamp(self.allocated_extra, self.extra);
        let height = u64::from(self.floor) + boundary - self.allocated_extra;
        self.allocated_extra = boundary;
        // When hard floors fit, the budget bounds every row by u32::MAX.
        // When they do not, extra is zero and height is just the small floor.
        Some(height as u32)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.next;
        (remaining, Some(remaining))
    }
}

impl<F: Fn(usize) -> RowSpec> ExactSizeIterator for RowAllocation<F> {}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn spec(weight: f32, min_height: u32) -> RowSpec {
        RowSpec::new(weight, min_height)
    }

    #[test]
    fn weighted_surplus_and_integer_residue_are_exact() {
        let rows = allocate_row_heights(2, 101, 1, 0, |i| spec([7.0, 3.0][i], 1));
        assert_eq!(rows.collect::<Vec<_>>(), vec![70, 30]);
        assert_eq!(
            allocate_row_heights(3, 100, 0, 0, |_| spec(1.0, 1)).collect::<Vec<_>>(),
            vec![33, 34, 33]
        );
    }

    #[test]
    fn borders_gaps_and_client_minima_share_one_budget() {
        let rows = allocate_row_heights(2, 100, 10, 2, |i| spec(1.0, [60, 10][i]));
        assert_eq!(rows.gap(), 10);
        assert!(rows.minima_satisfied());
        assert_eq!(rows.collect::<Vec<_>>(), vec![70, 20]);
    }

    #[test]
    fn impossible_minima_compress_above_the_hard_floor() {
        let rows = allocate_row_heights(2, 25, 0, 2, |i| spec(1.0, [21, 11][i]));
        assert!(!rows.minima_satisfied());
        assert_eq!(rows.overflow(), 0);
        assert_eq!(rows.collect::<Vec<_>>(), vec![15, 10]);
    }

    #[test]
    fn impossible_hard_floor_is_explicit_and_never_negative() {
        let rows = allocate_row_heights(3, 4, 100, 2, |_| spec(1.0, 100));
        assert_eq!(rows.gap(), 0);
        assert_eq!(rows.overflow(), 11);
        assert!(!rows.minima_satisfied());
        assert_eq!(rows.collect::<Vec<_>>(), vec![5, 5, 5]);
    }

    #[test]
    fn gap_compression_reserves_borders_and_one_interior_pixel() {
        let rows = allocate_row_heights(3, 19, 100, 2, |_| spec(1.0, 1));
        assert_eq!(rows.gap(), 2);
        assert_eq!(rows.collect::<Vec<_>>(), vec![5, 5, 5]);
    }

    #[test]
    fn empty_and_singleton_columns_are_total() {
        assert_eq!(
            allocate_row_heights(0, 100, 10, 2, |_| panic!("empty callback")).count(),
            0
        );
        let rows = allocate_row_heights(1, 100, 10, 2, |_| spec(f32::NAN, 0));
        assert_eq!(rows.gap(), 0);
        assert_eq!(rows.collect::<Vec<_>>(), vec![100]);
    }

    #[test]
    fn maximum_budget_and_hints_do_not_overflow() {
        let rows = allocate_row_heights(2, u32::MAX, u32::MAX, u32::MAX, |_| {
            spec(f32::MAX, u32::MAX)
        });
        let gap = rows.gap();
        let heights: Vec<_> = rows.collect();
        assert_eq!(
            heights.iter().map(|&h| u64::from(h)).sum::<u64>() + u64::from(gap),
            u64::from(u32::MAX)
        );
    }

    proptest! {
        #[test]
        fn every_budget_has_an_exact_deterministic_partition(
            height in any::<u32>(), gap in any::<u32>(), border in any::<u32>(),
            specs in prop::collection::vec((any::<u32>(), any::<u32>()), 1..100),
        ) {
            let row = |i: usize| spec(f32::from_bits(specs[i].0), specs[i].1);
            let rows = allocate_row_heights(specs.len(), height, gap, border, row);
            let actual_gap = rows.gap();
            let overflow = rows.overflow();
            let satisfied = rows.minima_satisfied();
            let heights: Vec<_> = rows.collect();
            prop_assert_eq!(&heights, &allocate_row_heights(specs.len(), height, gap, border, row).collect::<Vec<_>>());
            let used = heights.iter().map(|&h| u64::from(h)).sum::<u64>()
                + (specs.len() as u64 - 1) * u64::from(actual_gap);
            prop_assert_eq!(used, u64::from(height) + overflow);
            let borders = 2 * border.min(u16::MAX as u32);
            for (i, &height) in heights.iter().enumerate() {
                prop_assert!(height > borders);
                if satisfied {
                    prop_assert!(u64::from(height) >= u64::from(specs[i].1.max(1)) + u64::from(borders));
                }
            }
        }
    }
}
