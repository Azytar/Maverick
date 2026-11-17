//! Bounded arithmetic for horizontal column navigation.

/// Clamps `index` to a valid position in a non-empty sequence.
#[inline]
pub fn clamp_index(index: usize, len: usize) -> usize {
    debug_assert!(len > 0);
    index.min(len - 1)
}

/// Returns the preceding index in a non-empty circular sequence.
#[inline]
pub fn previous_index(index: usize, len: usize) -> usize {
    debug_assert!(len > 0);
    debug_assert!(index < len);
    if index == 0 {
        len - 1
    } else {
        index - 1
    }
}

/// Returns the following index in a non-empty circular sequence.
#[inline]
pub fn next_index(index: usize, len: usize) -> usize {
    debug_assert!(len > 0);
    debug_assert!(index < len);
    if index == len - 1 {
        0
    } else {
        index + 1
    }
}

#[cfg(test)]
mod tests {
    use super::{clamp_index, next_index, previous_index};

    #[test]
    fn clamps_out_of_range_indices() {
        assert_eq!(clamp_index(0, 1), 0);
        assert_eq!(clamp_index(usize::MAX, 1), 0);
        assert_eq!(clamp_index(usize::MAX, usize::MAX), usize::MAX - 1);
    }

    #[test]
    fn circular_navigation_is_bounded_and_reversible() {
        for len in 1..=128 {
            for index in 0..len {
                let next = next_index(index, len);
                let previous = previous_index(index, len);
                assert!(next < len && previous < len);
                assert_eq!(previous_index(next, len), index);
                assert_eq!(next_index(previous, len), index);
            }
        }
    }

    #[test]
    fn circular_navigation_handles_usize_boundary() {
        let len = usize::MAX;
        assert_eq!(next_index(len - 1, len), 0);
        assert_eq!(previous_index(0, len), len - 1);
    }
}
