//! Formulas for the two far-cell signals carried in the `/map` and `/map/delta` payloads: pulse
//! (short-term activity — velocity, momentum, and a surge multiplier that rewards a cell picking
//! up pace against its own history) and patina (long-term build-up — a sum of per-author marks,
//! log-capped so no single author dominates, times a tenure boost). Both are quantised to a `u8`
//! for the wire.
//!
//! Downvotes are deliberately not an input to patina — [`PatinaInputs`] has no downvote field, so
//! there is no way for a downvote to lower it. Pulse may still read a downvote storm as "alive"
//! (it only sees post counts), which is intentional; patina cannot be moved by voting at all.

// ── Pulse ──────────────────────────────────────────────────────────────────────

const W_VELOCITY: f64 = 2.0;
const W_MOMENTUM: f64 = 1.0;
const SURGE_CLAMP_MAX: f64 = 4.0;
const MIN_SURGE_WEEKS: f64 = 3.0;
const MIN_SURGE_TOTAL: i64 = 5;
const PULSE_QUANTISE_K: f64 = 12.0;

/// The raw counts a cell's pulse is computed from: how much just happened (`velocity`,
/// `momentum`), how many distinct people it happened among (`distinct_authors`), and enough of
/// the cell's history (`total`, `weeks_since_first`) to judge whether recent activity is a surge
/// against its own baseline.
#[derive(Debug, Clone)]
pub struct PulseInputs {
    pub velocity: i64,
    pub momentum: i64,
    pub distinct_authors: i64,
    pub total: i64,
    pub weeks_since_first: f64,
}

/// How far `momentum` (last 7d) is running above the cell's all-time weekly baseline, clamped to
/// [`SURGE_CLAMP_MAX`]. Returns `1.0` (neutral — no surge boost or penalty) when the cell is too
/// young or too sparse ([`MIN_SURGE_WEEKS`], [`MIN_SURGE_TOTAL`]) for a baseline to be meaningful.
pub fn surge(i: &PulseInputs) -> f64 {
    if i.weeks_since_first < MIN_SURGE_WEEKS || i.total < MIN_SURGE_TOTAL {
        return 1.0;
    }
    let baseline = i.total as f64 / i.weeks_since_first;
    if baseline <= 0.0 {
        return 1.0;
    }
    (i.momentum as f64 / baseline).min(SURGE_CLAMP_MAX)
}

/// Unquantised pulse: weighted volume (velocity counts more than momentum — freshness matters)
/// times the surge multiplier, times a log-scaled breadth boost so a cell posted to by many
/// distinct authors reads as more alive than the same volume from one author.
pub fn pulse_raw(i: &PulseInputs) -> f64 {
    let volume = W_VELOCITY * i.velocity as f64 + W_MOMENTUM * i.momentum as f64;
    volume * surge(i) * (1.0 + i.distinct_authors.max(0) as f64).log2()
}

/// Compresses a non-negative raw pulse onto a `u8` via `log2(1 + raw)`, so the byte's resolution
/// is finest at low activity and coarsens as a cell gets louder. Saturates at 255.
pub fn quantise_log_u8(raw: f64) -> u8 {
    (PULSE_QUANTISE_K * (1.0 + raw.max(0.0)).log2())
        .round()
        .min(255.0) as u8
}

/// A cell's wire-ready pulse byte: [`pulse_raw`] quantised by [`quantise_log_u8`].
pub fn pulse(i: &PulseInputs) -> u8 {
    quantise_log_u8(pulse_raw(i))
}

// ── Patina ─────────────────────────────────────────────────────────────────────

const W_UP: f64 = 0.01; // upvote weight inside an author's log-capped term (~100 upvotes ≈ one post)
const PATINA_SLOPE: f64 = 12.0; // byte steps per doubling of raw build-up (anchor-calibrated later)
const PATINA_OFFSET: f64 = 0.0;

/// One distinct author's contribution to a cell: how much they've posted here and how much of
/// that was upvoted. Everything a `PatinaInputs` knows about that author.
#[derive(Debug, Clone)]
pub struct AuthorMarks {
    pub posts: i64,
    pub upvotes: i64,
}

/// A cell's patina inputs: one [`AuthorMarks`] per distinct author who has ever posted there,
/// plus how many distinct calendar months have seen at least one post. There is no downvote
/// field — downvotes structurally cannot lower patina.
#[derive(Debug, Clone)]
pub struct PatinaInputs {
    pub authors: Vec<AuthorMarks>,
    pub active_months: i64,
}

/// Parameterised version of [`author_term`] with the upvote weight exposed, so a calibration bench
/// can sweep `w_up` against the real bench dataset without touching the shipped constant.
/// [`author_term`] delegates here with [`W_UP`].
pub fn author_term_weighted(m: &AuthorMarks, w_up: f64) -> f64 {
    (1.0 + m.posts.max(0) as f64 + w_up * m.upvotes.max(0) as f64).log2()
}

/// One author's mark: everything they've done here, log-capped so no single author dominates.
/// Upvotes carry a tiny weight inside the same log — endorsement seasons the mark, never drives
/// it.
pub(crate) fn author_term(m: &AuthorMarks) -> f64 {
    author_term_weighted(m, W_UP)
}

/// Build-up: the sum of per-author marks. Breadth is the *number* of terms, so growth comes from
/// more people leaving marks, not more posts by one person.
pub fn build_up(i: &PatinaInputs) -> f64 {
    i.authors.iter().map(author_term).sum()
}

/// Parameterised version of [`patina_raw`] with the upvote weight exposed, so a calibration bench
/// can see how much of a cell's patina is attributable to votes at other candidate weights.
/// [`patina_raw`] delegates here with [`W_UP`].
pub fn patina_raw_weighted(i: &PatinaInputs, w_up: f64) -> f64 {
    let build_up: f64 = i
        .authors
        .iter()
        .map(|m| author_term_weighted(m, w_up))
        .sum();
    build_up * (1.0 + i.active_months.max(0) as f64).log2()
}

/// Raw patina: build-up times a logarithmic tenure boost. Monotone in every input — posts,
/// authors, months, upvotes — so only removing content can lower it. Downvotes are not
/// represented at all.
pub fn patina_raw(i: &PatinaInputs) -> f64 {
    patina_raw_weighted(i, W_UP)
}

/// Parameterised version of [`quantise_log_linear_u8`] with slope/offset exposed, so a calibration
/// bench can try alternate curves against the real bench dataset before committing a new constant.
/// [`quantise_log_linear_u8`] delegates here with [`PATINA_SLOPE`]/[`PATINA_OFFSET`].
pub fn quantise_log_linear_u8_with(raw: f64, slope: f64, offset: f64) -> u8 {
    (slope * raw.max(1.0).log2() + offset)
        .round()
        .clamp(0.0, 255.0) as u8
}

/// Compresses a non-negative raw patina onto a `u8`, linear in `log2(raw)`: every doubling of
/// build-up costs a fixed number of byte steps, so the ceiling stays expensive without flattening
/// the top of the scale. `raw <= 1.0` floors to `0`; saturates at `255`.
pub fn quantise_log_linear_u8(raw: f64) -> u8 {
    quantise_log_linear_u8_with(raw, PATINA_SLOPE, PATINA_OFFSET)
}

/// A cell's wire-ready patina byte: [`patina_raw`] quantised by [`quantise_log_linear_u8`].
pub fn patina(i: &PatinaInputs) -> u8 {
    quantise_log_linear_u8(patina_raw(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantise_log_linear_u8_floors_at_or_below_one() {
        assert_eq!(quantise_log_linear_u8(0.0), 0);
        assert_eq!(quantise_log_linear_u8(0.5), 0);
        assert_eq!(quantise_log_linear_u8(1.0), 0);
    }

    #[test]
    fn quantise_log_linear_u8_saturates_at_255() {
        assert_eq!(quantise_log_linear_u8(2f64.powi(22)), 255);
    }

    /// `PatinaInputs` structurally has no downvote field, so there is no code path by which a
    /// downvote could reach `patina_raw`. This test documents that guarantee rather than
    /// generating one — there is nothing to feed a proptest to move.
    #[test]
    fn patina_inputs_has_no_downvote_field() {
        let inputs = PatinaInputs {
            authors: vec![AuthorMarks {
                posts: 3,
                upvotes: 1,
            }],
            active_months: 2,
        };
        // If a `downvotes` field existed, this struct literal would need to name it.
        let _ = patina_raw(&inputs);
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        // ── Pulse generators ─────────────────────────────────────────────────

        fn count_strategy() -> impl Strategy<Value = i64> {
            0i64..100_000
        }

        fn weeks_strategy() -> impl Strategy<Value = f64> {
            0.0f64..520.0
        }

        fn pulse_inputs_strategy() -> impl Strategy<Value = PulseInputs> {
            (
                count_strategy(),
                count_strategy(),
                count_strategy(),
                count_strategy(),
                weeks_strategy(),
            )
                .prop_map(
                    |(velocity, momentum, distinct_authors, total, weeks_since_first)| {
                        PulseInputs {
                            velocity,
                            momentum,
                            distinct_authors,
                            total,
                            weeks_since_first,
                        }
                    },
                )
        }

        proptest! {
            /// Raising `velocity` alone never lowers `pulse_raw` — it only adds to weighted volume.
            #[test]
            fn pulse_monotone_in_velocity(i in pulse_inputs_strategy(), bump in 0i64..10_000) {
                let before = pulse_raw(&i);
                let after = pulse_raw(&PulseInputs { velocity: i.velocity + bump, ..i });
                prop_assert!(after >= before);
            }

            /// Raising `momentum` alone never lowers `pulse_raw` — it adds to weighted volume and
            /// can only raise (never lower) the surge multiplier's numerator.
            #[test]
            fn pulse_monotone_in_momentum(i in pulse_inputs_strategy(), bump in 0i64..10_000) {
                let before = pulse_raw(&i);
                let after = pulse_raw(&PulseInputs { momentum: i.momentum + bump, ..i });
                prop_assert!(after >= before);
            }

            /// Raising `distinct_authors` alone never lowers `pulse_raw` — the breadth term is a
            /// non-decreasing function of it.
            #[test]
            fn pulse_monotone_in_distinct_authors(i in pulse_inputs_strategy(), bump in 0i64..10_000) {
                let before = pulse_raw(&i);
                let after = pulse_raw(&PulseInputs { distinct_authors: i.distinct_authors + bump, ..i });
                prop_assert!(after >= before);
            }

            /// With velocity/momentum/total/weeks held fixed, more distinct authors never scores
            /// lower — breadth can't be beaten by the same volume concentrated in fewer people.
            #[test]
            fn pulse_breadth_beats_volume(i in pulse_inputs_strategy(), extra_authors in 0i64..1_000) {
                let narrower = pulse_raw(&i);
                let broader = pulse_raw(&PulseInputs { distinct_authors: i.distinct_authors + extra_authors, ..i });
                prop_assert!(broader >= narrower);
            }

            /// A cell with no recent activity at all (velocity and momentum both zero) has zero
            /// raw pulse, regardless of surge or breadth.
            #[test]
            fn pulse_zero_activity_zero_pulse(
                distinct_authors in count_strategy(),
                total in count_strategy(),
                weeks_since_first in weeks_strategy(),
            ) {
                let i = PulseInputs { velocity: 0, momentum: 0, distinct_authors, total, weeks_since_first };
                prop_assert_eq!(pulse_raw(&i), 0.0);
            }

            /// Below either surge guard threshold, `surge` is pinned to the neutral value `1.0`
            /// regardless of what momentum says.
            #[test]
            fn pulse_guard_neutralises_surge(i in pulse_inputs_strategy()) {
                if i.weeks_since_first < MIN_SURGE_WEEKS || i.total < MIN_SURGE_TOTAL {
                    prop_assert_eq!(surge(&i), 1.0);
                }
            }

            /// Past the guard thresholds, momentum tracking the all-time weekly baseline yields a
            /// surge close to neutral (1.0) — surge should reward *deviation* from baseline, not
            /// baseline-matching activity.
            ///
            /// `total` is generated as `ceil(weeks) + extra` so `baseline = total / weeks` is
            /// always `>= 1.0`. Below that, integer rounding of `momentum` against a sub-1
            /// baseline can swing the ratio by up to 100% on its own (e.g. `total=5, weeks=10`
            /// gives `baseline=0.5`, `momentum=round(0.5)=1`, `surge=2.0`) — a quantisation
            /// artifact of matching a fractional baseline with an integer count, not a
            /// meaningful surge signal, so it's out of scope for this property.
            #[test]
            fn pulse_baseline_neutrality(
                weeks_since_first in MIN_SURGE_WEEKS..520.0,
                total_extra in 0i64..100_000,
                distinct_authors in count_strategy(),
                velocity in count_strategy(),
            ) {
                let min_total = (weeks_since_first.ceil() as i64).max(MIN_SURGE_TOTAL);
                let total = min_total + total_extra;
                let baseline = total as f64 / weeks_since_first;
                let momentum = baseline.round() as i64;
                let i = PulseInputs { velocity, momentum, distinct_authors, total, weeks_since_first };
                prop_assert!((surge(&i) - 1.0).abs() <= 0.5);
            }

            /// `surge` is always within its documented range, whether guarded to neutral or
            /// computed and clamped.
            #[test]
            fn pulse_surge_bounded(i in pulse_inputs_strategy()) {
                let s = surge(&i);
                prop_assert!((0.0..=SURGE_CLAMP_MAX).contains(&s));
            }

            /// `quantise_log_u8` is monotone in its input and never panics across the full
            /// non-negative range, including values well past saturation.
            #[test]
            fn pulse_quantise_log_u8_monotone_total(raw1 in 0.0f64..1_000_000.0, extra in 0.0f64..1_000_000.0) {
                let raw2 = raw1 + extra;
                prop_assert!(quantise_log_u8(raw1) <= quantise_log_u8(raw2));
            }
        }

        // ── Patina generators ────────────────────────────────────────────────

        fn author_marks_strategy() -> impl Strategy<Value = AuthorMarks> {
            (0i64..500, 0i64..5_000).prop_map(|(posts, upvotes)| AuthorMarks { posts, upvotes })
        }

        fn patina_inputs_strategy() -> impl Strategy<Value = PatinaInputs> {
            (
                proptest::collection::vec(author_marks_strategy(), 0..40),
                0i64..600,
            )
                .prop_map(|(authors, active_months)| PatinaInputs {
                    authors,
                    active_months,
                })
        }

        proptest! {
            /// Raising one author's `posts` never lowers `patina_raw` — `author_term`, and hence
            /// `build_up`, is non-decreasing in `posts`.
            #[test]
            fn patina_monotone_in_posts(mut i in patina_inputs_strategy(), which in 0usize..40, bump in 0i64..1_000) {
                prop_assume!(!i.authors.is_empty());
                let idx = which % i.authors.len();
                let before = patina_raw(&i);
                i.authors[idx].posts += bump;
                let after = patina_raw(&i);
                prop_assert!(after >= before);
            }

            /// Raising one author's `upvotes` never lowers `patina_raw`.
            #[test]
            fn patina_monotone_in_upvotes(mut i in patina_inputs_strategy(), which in 0usize..40, bump in 0i64..1_000) {
                prop_assume!(!i.authors.is_empty());
                let idx = which % i.authors.len();
                let before = patina_raw(&i);
                i.authors[idx].upvotes += bump;
                let after = patina_raw(&i);
                prop_assert!(after >= before);
            }

            /// Appending a new author who has posted at least once never lowers `patina_raw` — it
            /// strictly raises `build_up` by that author's (strictly positive) term.
            #[test]
            fn patina_monotone_in_authors(i in patina_inputs_strategy(), new_posts in 1i64..500, new_upvotes in 0i64..5_000) {
                let before = patina_raw(&i);
                let mut authors = i.authors;
                authors.push(AuthorMarks { posts: new_posts, upvotes: new_upvotes });
                let after = patina_raw(&PatinaInputs { authors, active_months: i.active_months });
                prop_assert!(after >= before);
            }

            /// Raising `active_months` never lowers `patina_raw` — the tenure boost is a
            /// non-decreasing function of it.
            #[test]
            fn patina_monotone_in_months(i in patina_inputs_strategy(), bump in 0i64..600) {
                let before = patina_raw(&i);
                let after = patina_raw(&PatinaInputs { active_months: i.active_months + bump, ..i });
                prop_assert!(after >= before);
            }

            /// `k` authors with one post each out-scores a single author with `k` posts — the
            /// single-author log cap means volume can't substitute for breadth.
            #[test]
            fn patina_breadth_beats_volume(k in 1i64..200) {
                let broad = PatinaInputs {
                    authors: (0..k).map(|_| AuthorMarks { posts: 1, upvotes: 0 }).collect(),
                    active_months: 1,
                };
                let narrow = PatinaInputs {
                    authors: vec![AuthorMarks { posts: k, upvotes: 0 }],
                    active_months: 1,
                };
                prop_assert!(build_up(&broad) >= build_up(&narrow));
            }

            /// For one author, adding a post raises `author_term` at least as much as adding one
            /// upvote does — the tiny `W_UP` weight keeps upvotes strictly weaker than posts.
            #[test]
            fn patina_upvotes_weaker_than_posts(m in author_marks_strategy()) {
                let base = author_term(&m);
                let plus_post = author_term(&AuthorMarks { posts: m.posts + 1, upvotes: m.upvotes });
                let plus_upvote = author_term(&AuthorMarks { posts: m.posts, upvotes: m.upvotes + 1 });
                prop_assert!((plus_post - base) >= (plus_upvote - base));
            }

            /// A spam cell (a couple of authors each posting heavily in a single month) scores
            /// strictly lower than a landmark cell (many authors, each posting lightly, over a
            /// long tenure) — volume from few hands can't outscore breadth sustained over time.
            #[test]
            fn patina_spam_dies_relational(
                spam_authors in proptest::collection::vec((500i64..3_000, 0i64..5_000), 1..=2),
                landmark_authors in proptest::collection::vec((1i64..5, 0i64..5_000), 30..60),
            ) {
                let spam = PatinaInputs {
                    authors: spam_authors.into_iter().map(|(posts, upvotes)| AuthorMarks { posts, upvotes }).collect(),
                    active_months: 1,
                };
                let landmark = PatinaInputs {
                    authors: landmark_authors.into_iter().map(|(posts, upvotes)| AuthorMarks { posts, upvotes }).collect(),
                    active_months: 12,
                };
                prop_assert!(patina_raw(&spam) < patina_raw(&landmark));
            }

            /// `quantise_log_linear_u8` is monotone in its input across the full non-negative
            /// range and never panics.
            #[test]
            fn patina_quantise_log_linear_monotone(raw1 in 0.0f64..1e8, extra in 0.0f64..1e8) {
                let raw2 = raw1 + extra;
                prop_assert!(quantise_log_linear_u8(raw1) <= quantise_log_linear_u8(raw2));
            }
        }
    }
}
