//! Independent materialized oracle for [`maverick_core::rows`].
//!
//! It deliberately does not share the production iterator or its running
//! state: every prefix is recomputed from scratch. The integer reference is an
//! exact rational specification for integer weights; the floating one is the
//! documented f64 rounding contract for arbitrary weights.

use maverick_core::rows::{allocate_row_heights, RowSpec};

#[derive(Debug)]
struct Reference {
    heights: Vec<u32>,
    gap: u32,
    overflow: u64,
    minima_satisfied: bool,
}

/// Integer-rational specification for integer weights. Test weights are small
/// positive integers: its half-up boundaries are exact, independent of floats.
fn integer_reference(specs: &[RowSpec], height: u32, gap: u32, border: u32) -> Reference {
    if specs.is_empty() {
        return Reference {
            heights: vec![],
            gap: 0,
            overflow: 0,
            minima_satisfied: true,
        };
    }
    let floor = 1u128 + 2 * u128::from(border.min(u16::MAX as u32));
    let hard = floor * specs.len() as u128;
    let room = u128::from(height).saturating_sub(hard);
    let gaps = specs.len() - 1;
    let gap = if gaps == 0 {
        0
    } else {
        u128::from(gap).min(room / gaps as u128)
    };
    let extra = room - gap * gaps as u128;
    let demands: Vec<_> = specs
        .iter()
        .map(|r| u128::from(r.min_height.max(1) - 1))
        .collect();
    let weights: Vec<_> = specs
        .iter()
        .map(|r| {
            if r.weight.is_finite() && r.weight > 0.0 {
                r.weight as u128
            } else {
                1
            }
        })
        .collect();
    let demand: u128 = demands.iter().sum();
    let total_weight: u128 = weights.iter().sum();
    // Materialize every prefix independently. Quadratic and allocation-heavy
    // on purpose: the oracle is simple and cannot share an iterator-state bug.
    let mut boundaries = vec![0u128];
    for end in 1..=specs.len() {
        let d: u128 = demands[..end].iter().sum();
        let w: u128 = weights[..end].iter().sum();
        boundaries.push(if end == specs.len() {
            extra
        } else if demand > extra {
            extra * d / demand
        } else {
            let numerator = (extra - demand) * w;
            d + (2 * numerator + total_weight) / (2 * total_weight)
        });
    }
    Reference {
        heights: boundaries
            .windows(2)
            .map(|b| (floor + b[1] - b[0]) as u32)
            .collect(),
        gap: gap as u32,
        overflow: hard.saturating_sub(u128::from(height)) as u64,
        minima_satisfied: hard <= u128::from(height) && demand <= extra,
    }
}

/// Same documented prefix policy for arbitrary f32 weights, evaluated from
/// materialized prefix sums. f64 is part of this reference's rounding contract;
/// `integer_reference` above separately certifies an exact rational domain.
fn floating_reference(specs: &[RowSpec], height: u32, gap: u32, border: u32) -> Reference {
    let mut reference = integer_reference(
        &specs
            .iter()
            .map(|r| RowSpec::new(1.0, r.min_height))
            .collect::<Vec<_>>(),
        height,
        gap,
        border,
    );
    if specs.is_empty() || !reference.minima_satisfied {
        return reference;
    }
    let floor = 1 + 2 * border.min(u16::MAX as u32);
    let demand: u64 = specs
        .iter()
        .map(|r| u64::from(r.min_height.max(1) - 1))
        .sum();
    let extra = u64::from(height)
        - specs.len() as u64 * u64::from(floor)
        - (specs.len() as u64 - 1) * u64::from(reference.gap);
    let surplus = extra - demand;
    let weights: Vec<_> = specs
        .iter()
        .map(|r| {
            if r.weight.is_finite() && r.weight > 0.0 {
                f64::from(r.weight)
            } else {
                1.0
            }
        })
        .collect();
    let total: f64 = weights.iter().sum();
    let mut boundaries = vec![0u64];
    for end in 1..=specs.len() {
        let d: u64 = specs[..end]
            .iter()
            .map(|r| u64::from(r.min_height.max(1) - 1))
            .sum();
        let w: f64 = weights[..end].iter().sum();
        boundaries.push(if end == specs.len() {
            extra
        } else {
            d + (surplus as f64 * w / total).round() as u64
        });
    }
    reference.heights = boundaries
        .windows(2)
        .map(|b| (u64::from(floor) + b[1] - b[0]) as u32)
        .collect();
    reference
}

fn check(specs: &[RowSpec], height: u32, gap: u32, border: u32, reference: Reference) {
    let actual = allocate_row_heights(specs.len(), height, gap, border, |i| specs[i]);
    assert_eq!(
        actual.gap(),
        reference.gap,
        "gap specs={specs:?} H={height} g={gap} b={border}"
    );
    assert_eq!(actual.overflow(), reference.overflow);
    assert_eq!(actual.minima_satisfied(), reference.minima_satisfied);
    let heights: Vec<_> = actual.collect();
    assert_eq!(
        heights, reference.heights,
        "specs={specs:?} H={height} g={gap} b={border}"
    );
    if !specs.is_empty() {
        assert_eq!(
            heights.iter().map(|&h| u64::from(h)).sum::<u64>()
                + (specs.len() as u64 - 1) * u64::from(reference.gap),
            u64::from(height) + reference.overflow
        );
    }
    assert_eq!(
        heights,
        allocate_row_heights(specs.len(), height, gap, border, |i| specs[i]).collect::<Vec<_>>()
    );
}

#[test]
fn exhaustive_small_budgets_match_exact_rational_oracle() {
    for count in 0..=3usize {
        let combinations = 9usize.pow(count as u32);
        for combination in 0..combinations {
            let mut encoded = combination;
            let specs: Vec<_> = (0..count)
                .map(|_| {
                    let v = encoded % 9;
                    encoded /= 9;
                    RowSpec::new([1.0, 2.0, 7.0][v % 3], [0, 1, 5][v / 3])
                })
                .collect();
            for height in 0..=24 {
                for border in 0..=2 {
                    for gap in 0..=3 {
                        check(
                            &specs,
                            height,
                            gap,
                            border,
                            integer_reference(&specs, height, gap, border),
                        );
                    }
                }
            }
        }
    }
}

fn next(state: &mut u64) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 16) as u32
}

#[test]
fn seeded_extreme_budgets_match_exact_rational_oracle() {
    for seed in 0..10 {
        let mut rng = 0x7d49_9f8a_26ca_3701u64 ^ seed;
        for step in 0..1000 {
            let count = (next(&mut rng) % 32 + 1) as usize;
            let height = next(&mut rng);
            let gap = if step % 2 == 0 {
                next(&mut rng) % 100
            } else {
                next(&mut rng)
            };
            let border = if step % 2 == 0 {
                next(&mut rng) % 10
            } else {
                next(&mut rng)
            };
            let specs: Vec<_> = (0..count)
                .map(|_| {
                    RowSpec::new(
                        (next(&mut rng) % 1000 + 1) as f32,
                        if step % 2 == 0 {
                            next(&mut rng) % 1000
                        } else {
                            next(&mut rng)
                        },
                    )
                })
                .collect();
            check(
                &specs,
                height,
                gap,
                border,
                integer_reference(&specs, height, gap, border),
            );
        }
    }
}

#[test]
fn invalid_and_extreme_weights_match_materialized_reference() {
    let special = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -1.0,
        0.0,
        f32::MIN_POSITIVE,
        f32::from_bits(1),
        f32::MAX,
        1.0,
        7.0,
    ];
    for seed in 0..10 {
        let mut rng = 0x3e8f_b581_e3a2_8b21u64 ^ seed;
        for step in 0..1000 {
            let count = (next(&mut rng) % 32 + 1) as usize;
            let height = if step % 3 == 0 {
                next(&mut rng)
            } else {
                next(&mut rng) % 65536
            };
            let gap = next(&mut rng) % 100;
            let border = next(&mut rng) % 10;
            let specs: Vec<_> = (0..count)
                .map(|_| {
                    RowSpec::new(
                        if step % 2 == 0 {
                            special[(next(&mut rng) as usize) % special.len()]
                        } else {
                            f32::from_bits(next(&mut rng))
                        },
                        if step % 5 == 0 {
                            next(&mut rng)
                        } else {
                            next(&mut rng) % 100
                        },
                    )
                })
                .collect();
            check(
                &specs,
                height,
                gap,
                border,
                floating_reference(&specs, height, gap, border),
            );
        }
    }
}

/// The oracle must react to each input, or a green run would be meaningless.
#[test]
fn oracle_is_sensitive_to_every_parameter() {
    let specs = [
        RowSpec::new(1.0, 1),
        RowSpec::new(3.0, 1),
        RowSpec::new(1.0, 1),
    ];
    let base = integer_reference(&specs, 100, 2, 1).heights;

    let heavier = [
        RowSpec::new(1.0, 1),
        RowSpec::new(9.0, 1),
        RowSpec::new(1.0, 1),
    ];
    assert_ne!(
        base,
        integer_reference(&heavier, 100, 2, 1).heights,
        "weight"
    );

    let taller = [
        RowSpec::new(1.0, 40),
        RowSpec::new(3.0, 1),
        RowSpec::new(1.0, 1),
    ];
    assert_ne!(
        base,
        integer_reference(&taller, 100, 2, 1).heights,
        "minimum"
    );

    assert_ne!(base, integer_reference(&specs, 101, 2, 1).heights, "budget");
    assert_ne!(base, integer_reference(&specs, 100, 3, 1).heights, "gap");
    assert_ne!(base, integer_reference(&specs, 100, 2, 2).heights, "border");

    // Rounding: a truncating reference disagrees with the half-up contract on
    // a case whose weighted boundary lands above the integer part.
    let rounding = [
        RowSpec::new(1.0, 1),
        RowSpec::new(1.0, 1),
        RowSpec::new(1.0, 1),
    ];
    let reference = integer_reference(&rounding, 10, 0, 0);
    let truncated: Vec<u32> = {
        let room = 10u128 - 3;
        let mut previous = 0u128;
        let mut out = Vec::new();
        for end in 1..=3usize {
            let boundary = if end == 3 {
                room
            } else {
                room * end as u128 / 3
            };
            out.push((1 + boundary - previous) as u32);
            previous = boundary;
        }
        out
    };
    assert_ne!(reference.heights, truncated);
}
