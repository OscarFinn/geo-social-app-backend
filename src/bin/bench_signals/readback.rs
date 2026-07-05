//! Reads the seeded scenarios back through the real `get_map_far` SQL, builds `PulseInputs`/
//! `PatinaInputs` the same way `get_map_far` does, and runs the `far_signals` formulas — the point
//! is validating the whole seed → SQL → inputs → formula → byte chain, not just the formulas in
//! isolation (the property suite already covers those).

use sqlx::PgPool;

use backend::posts::db::get_map_far;
use backend::posts::far_signals::{self, PatinaInputs, PulseInputs};

use super::model::Scenario;
use super::report::{self, ScenarioResult};
use super::scan::{scan_author_marks, scan_cell_stats};

pub async fn run(pool: &PgPool, scenarios: &[Scenario]) -> anyhow::Result<()> {
    let cells: Vec<String> = scenarios.iter().map(|s| s.cell.clone()).collect();

    let stats = scan_cell_stats(pool, Some(&cells)).await?;
    let marks = scan_author_marks(pool, Some(&cells)).await?;

    let mut results = Vec::with_capacity(scenarios.len());
    for scenario in scenarios {
        let authors = marks.get(&scenario.cell).cloned().unwrap_or_default();
        let (total, last_24h, last_7d, active_months, weeks_since_first) =
            match stats.get(&scenario.cell) {
                Some(s) => (
                    s.total,
                    s.last_24h,
                    s.last_7d,
                    s.active_months,
                    s.weeks_since_first,
                ),
                None => (0, 0, 0, 0, 0.0),
            };

        let pulse_inputs = PulseInputs {
            velocity: last_24h,
            momentum: last_7d,
            distinct_authors: authors.len() as i64,
            total,
            weeks_since_first,
        };
        let upvotes: i64 = authors.iter().map(|m| m.upvotes).sum();
        let patina_inputs = PatinaInputs {
            authors,
            active_months,
        };

        results.push(ScenarioResult {
            name: scenario.name,
            total,
            authors: pulse_inputs.distinct_authors,
            months: active_months,
            upvotes,
            vel24h: last_24h,
            mom7d: last_7d,
            weeks: weeks_since_first,
            surge: far_signals::surge(&pulse_inputs),
            build_up: far_signals::build_up(&patina_inputs),
            patina_raw: far_signals::patina_raw(&patina_inputs),
            patina: far_signals::patina(&patina_inputs),
            pulse_raw: far_signals::pulse_raw(&pulse_inputs),
            pulse: far_signals::pulse(&pulse_inputs),
        });
    }

    report::print_scenario_table(&results);
    cross_check(pool, scenarios, &results).await?;
    report::print_comparisons(&results);

    Ok(())
}

/// Calls the real `get_map_far` over the scenario cells and verifies its pulse/patina bytes match
/// what this bench computed above, byte for byte — that's the "the real chain, not just the
/// formulas" guarantee this bench exists to make.
async fn cross_check(
    pool: &PgPool,
    scenarios: &[Scenario],
    results: &[ScenarioResult],
) -> anyhow::Result<()> {
    let cells: Vec<String> = scenarios.iter().map(|s| s.cell.clone()).collect();
    let by_cell = get_map_far(pool, &cells, &[]).await?;

    let mut mismatches = 0usize;
    for (scenario, expected) in scenarios.iter().zip(results) {
        match by_cell.get(&scenario.cell) {
            Some(agg) if agg.pulse == expected.pulse && agg.patina == expected.patina => {}
            Some(agg) => {
                println!(
                    "✗ MISMATCH {}: get_map_far pulse={} patina={} vs read-back pulse={} patina={}",
                    scenario.name, agg.pulse, agg.patina, expected.pulse, expected.patina
                );
                mismatches += 1;
            }
            None => {
                println!(
                    "✗ MISMATCH {}: get_map_far returned no row for cell {}",
                    scenario.name, scenario.cell
                );
                mismatches += 1;
            }
        }
    }

    if mismatches == 0 {
        println!(
            "\n✓ cross-check: get_map_far agrees with the read-back computation for all {} scenarios",
            scenarios.len()
        );
    } else {
        println!(
            "\n✗ cross-check: {mismatches} scenario(s) disagreed with get_map_far — see MISMATCH lines above"
        );
    }
    Ok(())
}
