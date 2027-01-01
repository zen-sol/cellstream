//! The integration tests as one binary: each one on its own compiled the
//! Readers and the Writers again, and took most of the time of the CI and
//! of the space of `target/`. One file of them: `cargo test --test all
//! xls::`. `memory.rs` and `budget_ceiling.rs` stay binaries of their own,
//! since they count what the whole process allocates.
#![expect(
    clippy::duplicate_mod,
    reason = "each file names the helpers of common/ it uses"
)]

mod active_sheet;
mod array_formulas;
mod bench_generator;
mod budget;
mod compression;
mod convert;
mod corpus;
mod csv;
mod csv_excel;
mod csv_options;
mod csv_round_trip;
mod custom_properties;
mod default_width;
mod editing_fixtures;
mod editor;
mod editor_blocks;
mod editor_cells;
mod editor_csv;
mod editor_drawings;
mod editor_formulas;
mod editor_links;
mod editor_merges;
mod editor_moves;
mod editor_ods;
mod editor_ods_cells;
mod editor_ods_formulas;
mod editor_ods_merges;
mod editor_ods_properties;
mod editor_ods_remove;
mod editor_ods_rename;
mod editor_ods_rows;
mod editor_ods_sheets;
mod editor_ods_styles;
mod editor_pivots;
mod editor_properties;
mod editor_ranges;
mod editor_remove;
mod editor_rename;
mod editor_rows;
mod editor_sheets;
mod editor_strings;
mod editor_styles;
mod editor_tables;
mod editor_widths;
mod editor_xls;
mod editor_xls_formulas;
mod editor_xls_merges;
mod editor_xls_properties;
mod editor_xls_remove;
mod editor_xls_rename;
mod editor_xls_rows;
mod editor_xls_sheets;
mod editor_xls_styles;
mod export;
mod formula_errors;
mod frozen_panes;
#[path = "common/helpers.rs"]
#[expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]
mod helpers;
mod io_errors;
mod model;
mod normal_font;
mod number_formats;
#[path = "ods_checklist.rs"]
mod ods_checklist_excel;
mod ods_oracle;
mod ods_reader;
mod ods_writer;
mod page_orientation;
mod password;
mod reader;
mod rich_text;
#[path = "round_trip.rs"]
mod round_trips;
mod sheet_visibility;
// Declared here only: a copy in each file would have a lock of its own, and
// two `soffice` would run at once.
#[path = "common/soffice.rs"]
mod soffice;
mod spool;
mod strict;
mod style_id;
mod temp_dir;
mod unread_contents;
mod xls;
#[path = "xls_checklist.rs"]
mod xls_checklist_excel;
mod xlsx;
#[path = "xlsx_checklist.rs"]
mod xlsx_checklist_excel;

/// With `autotests = false` a file that is neither here nor a `[[test]]` of
/// `Cargo.toml` would never run.
#[test]
fn every_test_file_runs() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let listed = concat!(include_str!("all.rs"), include_str!("../Cargo.toml"));
    let mut files = 0;
    for entry in std::fs::read_dir(folder).expect("the folder of the tests") {
        let name = entry.expect("a file of the tests").file_name();
        let name = name.to_string_lossy();
        let Some(module) = name.strip_suffix(".rs") else {
            continue;
        };
        files += 1;
        let named = [
            format!("\nmod {module};"),
            format!("\n#[path = \"{name}\"]"),
            format!("\npath = \"tests/{name}\""),
        ];
        let listed = listed.replace('\r', "");
        assert!(
            named.iter().any(|line| listed.contains(line)),
            "tests/{name} is not in tests/all.rs"
        );
    }
    assert!(files > 20, "{files}");
}
