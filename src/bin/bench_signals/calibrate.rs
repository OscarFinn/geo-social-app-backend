//! Dumps the real raw/byte distributions of the whole (pristine, pre-scenario-seeding) bench
//! dataset, so `PATINA_SLOPE`/`PATINA_OFFSET`/`W_UP` can be picked from actual shapes instead of
//! guessed. Runs the same two `get_map_far` scans with no cell filter.

use sqlx::PgPool;

use backend::posts::far_signals::{self, PatinaInputs, PulseInputs};

use super::report::{
    TopPatinaCell, print_byte_histogram, print_percentiles, print_top_patina_cells,
};
use super::scan::{scan_author_marks, scan_cell_stats};

/// One cell's full computed state — kept around (rather than discarded after the raw/byte scan)
/// so the W_UP sweep can recompute patina under alternate weights without re-querying the DB.
struct CellCalc {
    cell: String,
    total: i64,
    authors: i64,
    active_months: i64,
    patina_inputs: PatinaInputs,
    pulse_raw: f64,
    pulse_byte: u8,
    patina_raw: f64,
    patina_byte: u8,
}

fn sorted_f64(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v
}

pub async fn run(pool: &PgPool) -> anyhow::Result<()> {
    println!("── calibrate: whole-table pulse/patina distributions ──");

    let stats = scan_cell_stats(pool, None).await?;
    let marks = scan_author_marks(pool, None).await?;

    let mut cells = Vec::with_capacity(stats.len());
    for (cell, s) in &stats {
        let authors = marks.get(cell).cloned().unwrap_or_default();
        let pulse_inputs = PulseInputs {
            velocity: s.last_24h,
            momentum: s.last_7d,
            distinct_authors: authors.len() as i64,
            total: s.total,
            weeks_since_first: s.weeks_since_first,
        };
        let patina_inputs = PatinaInputs {
            authors,
            active_months: s.active_months,
        };
        let pulse_raw = far_signals::pulse_raw(&pulse_inputs);
        let pulse_byte = far_signals::pulse(&pulse_inputs);
        let patina_raw = far_signals::patina_raw(&patina_inputs);
        let patina_byte = far_signals::patina(&patina_inputs);
        cells.push(CellCalc {
            cell: cell.clone(),
            total: s.total,
            authors: pulse_inputs.distinct_authors,
            active_months: s.active_months,
            patina_inputs,
            pulse_raw,
            pulse_byte,
            patina_raw,
            patina_byte,
        });
    }
    println!("cell count: {}", cells.len());

    print_percentiles("pulse_raw", &sorted_f64(cells.iter().map(|c| c.pulse_raw)));
    print_percentiles(
        "patina_raw",
        &sorted_f64(cells.iter().map(|c| c.patina_raw)),
    );
    print_percentiles(
        "PULSE byte",
        &sorted_f64(cells.iter().map(|c| c.pulse_byte as f64)),
    );
    print_percentiles(
        "PATINA byte",
        &sorted_f64(cells.iter().map(|c| c.patina_byte as f64)),
    );

    let pulse_bytes: Vec<u8> = cells.iter().map(|c| c.pulse_byte).collect();
    let patina_bytes: Vec<u8> = cells.iter().map(|c| c.patina_byte).collect();
    print_byte_histogram("PULSE", &pulse_bytes);
    print_byte_histogram("PATINA", &patina_bytes);

    print_top10_patina(&cells);
    print_w_up_sweep(&cells);
    print_quantiser_reference_table();

    Ok(())
}

fn print_top10_patina(cells: &[CellCalc]) {
    let mut by_patina: Vec<&CellCalc> = cells.iter().collect();
    by_patina.sort_by(|a, b| b.patina_raw.partial_cmp(&a.patina_raw).unwrap());
    let top10: Vec<TopPatinaCell> = by_patina
        .iter()
        .take(10)
        .map(|c| TopPatinaCell {
            cell: &c.cell,
            total: c.total,
            authors: c.authors,
            months: c.active_months,
            patina_raw: c.patina_raw,
            patina: c.patina_byte,
        })
        .collect();
    print_top_patina_cells(&top10);
}

/// `w_up = 0` is the reference point — patina with votes fully ignored — against which the
/// shipped `0.01` and other candidates are judged.
fn print_w_up_sweep(cells: &[CellCalc]) {
    println!("\n  W_UP sweep (PATINA byte percentiles under the shipped quantiser):");
    for w_up in [0.0, 0.005, 0.01, 0.05] {
        let bytes = sorted_f64(cells.iter().map(|c| {
            far_signals::quantise_log_linear_u8(far_signals::patina_raw_weighted(
                &c.patina_inputs,
                w_up,
            )) as f64
        }));
        print_percentiles(&format!("w_up={w_up}"), &bytes);
    }
}

fn print_quantiser_reference_table() {
    println!("\n  quantiser reference table (byte at raw, by slope; offset=0):");
    let raws = [100.0, 1_000.0, 5_000.0, 50_000.0, 700_000.0];
    let slopes = [8.0, 12.0, 16.0];

    print!("  {:<10}", "raw");
    for slope in slopes {
        print!(" slope={slope:<5}");
    }
    println!();

    for raw in raws {
        print!("  {raw:<10}");
        for slope in slopes {
            let byte = far_signals::quantise_log_linear_u8_with(raw, slope, 0.0);
            print!(" {byte:<11}");
        }
        println!();
    }
}
