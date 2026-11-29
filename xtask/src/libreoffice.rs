//! `corpus compare`: the Values cellstream reads against the csv export of
//! `LibreOffice` headless, run by hand at the first acceptance of the corpus
//! snapshots (spec §12).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use cellstream::{Date, ErrorValue, ReadOptions, Value, open_path};

use crate::corpus::{Manifest, target};

/// A Cell where cellstream and `LibreOffice` disagree, or that cannot be
/// compared.
#[derive(Debug, PartialEq)]
pub struct Finding {
    /// 0-based, as in the csv.
    pub row: usize,
    /// 0-based, as in the csv.
    pub column: usize,
    /// The Value cellstream reads, in its `Debug` form.
    pub ours: String,
    /// The field of the csv.
    pub theirs: String,
    /// False when the field has a shape the comparison does not know.
    pub comparable: bool,
}

/// The comparison of one Sheet with its csv: the Cells are given one at a
/// time, then `finish` adds the fields of the csv no Cell matched.
pub struct SheetComparison {
    grid: Vec<Vec<String>>,
    findings: Vec<Finding>,
}

impl SheetComparison {
    /// Starts the comparison with the csv `LibreOffice` wrote for the Sheet.
    pub fn new(csv: &str) -> Self {
        Self {
            grid: parse_csv(csv),
            findings: Vec::new(),
        }
    }

    /// Compares the Cell at `row`, `column` (0-based) with its field.
    pub fn cell(&mut self, row: u32, column: u16, value: &Value<'_>) {
        let (row, column) = (row as usize, usize::from(column));
        // The field is taken: what is left at the end matched no Cell.
        let theirs = self
            .grid
            .get_mut(row)
            .and_then(|fields| fields.get_mut(column))
            .map_or_default(std::mem::take);
        let comparable = match agrees(value, &theirs) {
            Some(true) => return,
            Some(false) => true,
            None => false,
        };
        self.findings.push(Finding {
            row,
            column,
            ours: format!("{value:?}"),
            theirs,
            comparable,
        });
    }

    /// The findings, in the order of the Cells, then the fields no Cell
    /// matched.
    pub fn finish(mut self) -> Vec<Finding> {
        for (row, fields) in self.grid.into_iter().enumerate() {
            for (column, theirs) in fields.into_iter().enumerate() {
                if !theirs.is_empty() {
                    self.findings.push(Finding {
                        row,
                        column,
                        ours: format!("{:?}", Value::Empty),
                        theirs,
                        comparable: true,
                    });
                }
            }
        }
        self.findings
    }
}

/// The rows of a csv with `,` and `"`, where a quoted field can hold
/// separators, line breaks and `""` for a quote.
fn parse_csv(csv: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = csv.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(std::mem::take(&mut field)),
            '\r' if !quoted && chars.peek() == Some(&'\n') => {}
            '\n' if !quoted => {
                fields.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut fields));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !fields.is_empty() {
        fields.push(field);
        rows.push(fields);
    }
    rows
}

/// Whether the field of `LibreOffice` shows `value`; `None` when the field
/// has a shape the comparison does not know.
fn agrees(value: &Value<'_>, theirs: &str) -> Option<bool> {
    match value {
        Value::String(text) => Some(*text == theirs),
        Value::Empty => Some(theirs.is_empty()),
        Value::Number(number) => {
            Some(shown_number(theirs).is_some_and(|theirs| same_number(*number, theirs)))
        }
        Value::Bool(true) => Some(matches!(theirs, "TRUE" | "1")),
        Value::Bool(false) => Some(matches!(theirs, "FALSE" | "0")),
        Value::Error(error) => Some(theirs == error.code() || theirs == italian(error)),
        Value::Date(date) => moment(theirs, day_of(*date), 0.0),
        Value::DateTime(moment_of) => {
            let seconds = f64::from(moment_of.hour()) * 3600.0
                + f64::from(moment_of.minute()) * 60.0
                + f64::from(moment_of.second())
                + f64::from(moment_of.microsecond()) / 1e6;
            moment(theirs, day_of(moment_of.date()), seconds)
        }
        Value::Duration(span) => {
            #[expect(clippy::cast_precision_loss, reason = "compared to the second")]
            let ours = span.as_micros() as f64 / 1e6;
            match shown(theirs) {
                Some(Shown::Span(seconds)) => Some((seconds - ours).abs() < 1.0),
                // A span with the format of a date counts from 1899-12-30.
                Some(Shown::Moment { day, seconds }) => {
                    #[expect(clippy::cast_precision_loss, reason = "days of a calendar")]
                    let days = (day - days(1899, 12, 30)) as f64;
                    Some((days * 86_400.0 + seconds - ours).abs() < 1.0)
                }
                None => not_shown(theirs),
            }
        }
        _ => Some(false),
    }
}

/// Whether the field shows the `day` with the time of `seconds`, to the
/// second.
fn moment(theirs: &str, day: i64, seconds: f64) -> Option<bool> {
    match shown(theirs) {
        Some(Shown::Moment {
            day: shown,
            seconds: shown_seconds,
        }) => Some(same_day(day, shown) && (shown_seconds - seconds).abs() < 1.0),
        Some(Shown::Span(_)) => Some(false),
        None => not_shown(theirs),
    }
}

/// A date or a time in the forms `LibreOffice` writes in en-US, without the
/// format of the Cell: `MM/DD/YYYY`, `YYYY-MM-DD`, either followed by a time,
/// or a time alone (`hh:mm:ss`, `-hh:mm:ss`, `hh:mm:ss AM`).
enum Shown {
    /// A day, counted from 1970-01-01, and the seconds of its time.
    Moment { day: i64, seconds: f64 },
    /// A time alone, in seconds.
    Span(f64),
}

fn shown(text: &str) -> Option<Shown> {
    if let Some((date, time)) = text.split_once(' ')
        && let Some(day) = shown_day(date)
    {
        let seconds = shown_seconds(time)?;
        return Some(Shown::Moment { day, seconds });
    }
    if let Some(day) = shown_day(text) {
        return Some(Shown::Moment { day, seconds: 0.0 });
    }
    shown_seconds(text).map(Shown::Span)
}

fn shown_day(text: &str) -> Option<i64> {
    let number = |part: &str| -> Option<i64> {
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    let parts: Vec<&str> = text.split(['/', '-']).collect();
    let [a, b, c] = parts.as_slice() else {
        return None;
    };
    let (year, month, day) = if text.contains('/') {
        (number(c)?, number(a)?, number(b)?)
    } else {
        (number(a)?, number(b)?, number(c)?)
    };
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then(|| days(year, month, day))
}

/// The seconds of `[-]h:mm[:ss[.fff]][ AM|PM]`, negative with the sign.
fn shown_seconds(text: &str) -> Option<f64> {
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (text, half) = match text.split_once(' ') {
        Some((time, "AM")) => (time, Some(false)),
        Some((time, "PM")) => (time, Some(true)),
        Some(_) => return None,
        None => (text, None),
    };
    let parts: Vec<&str> = text.split(':').collect();
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let (hours, minutes, seconds) = match parts.as_slice() {
        [h, m] if digits(h) && digits(m) => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?, 0.0),
        [h, m, s] if digits(h) && digits(m) && s.split('.').all(digits) => (
            h.parse::<u32>().ok()?,
            m.parse::<u32>().ok()?,
            s.parse::<f64>().ok()?,
        ),
        _ => return None,
    };
    // 12 AM is midnight, 12 PM noon.
    let hours = match half {
        Some(false) => hours % 12,
        Some(true) => hours % 12 + 12,
        None => hours,
    };
    let seconds = f64::from(hours * 60 + minutes) * 60.0 + seconds;
    Some(if negative { -seconds } else { seconds })
}

/// A field that is no date or time: a difference when it is a number, the
/// shape of a Number Format otherwise, which cannot be compared.
fn not_shown(theirs: &str) -> Option<bool> {
    theirs.parse::<f64>().is_ok().then_some(false)
}

/// The day of `date`, counted from 1970-01-01.
fn day_of(date: Date) -> i64 {
    days(
        i64::from(date.year()),
        i64::from(date.month()),
        i64::from(date.day()),
    )
}

/// Whether `LibreOffice` shows the day `ours`: it has no 1900-02-29, so
/// before 1900-03-01 (serial 61) it shows the day before.
fn same_day(ours: i64, shown: i64) -> bool {
    shown == ours || (ours < days(1900, 3, 1) && shown == ours - 1)
}

/// The days from 1970-01-01 to a date of the proleptic Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The name `LibreOffice` in Italian shows for an Error Value; the others
/// keep their code. `Err:515` is its own code for `#GETTING_DATA`.
fn italian(error: &ErrorValue) -> &str {
    match error {
        ErrorValue::Value => "#VALORE!",
        ErrorValue::Ref => "#RIF!",
        ErrorValue::Name => "#NOME?",
        ErrorValue::Na => "#N/D",
        ErrorValue::GettingData => "Err:515",
        other => other.code(),
    }
}

/// The number of a field, also as a percentage (`62.5%`), which
/// `LibreOffice` writes for a percent format even with Values not as shown.
fn shown_number(theirs: &str) -> Option<f64> {
    match theirs.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok().map(|percent| percent / 100.0),
        None => theirs.parse().ok(),
    }
}

/// Equal to the 15 significant digits `LibreOffice` writes: within one unit
/// of the 15th digit, since it rounds the last one its own way.
fn same_number(ours: f64, theirs: f64) -> bool {
    (ours - theirs).abs() <= ours.abs().max(theirs.abs()) * 1e-14
}

/// Compares every file of the corpus under `root` with its csv export by
/// `LibreOffice` (`CELLSTREAM_SOFFICE`), writes the findings to `report`
/// and prints the counts. The csv are kept in `work`: a file already
/// converted is not converted again.
pub fn compare_command(root: &Path, work: &Path, report: &Path) -> Result<(), String> {
    let soffice = std::env::var("CELLSTREAM_SOFFICE")
        .map_err(|_| "CELLSTREAM_SOFFICE must be the path of soffice".to_owned())?;
    let text = std::fs::read_to_string(root.join("manifest.toml"))
        .map_err(|error| format!("corpus/manifest.toml: {error}"))?;
    let manifest = Manifest::parse(&text)?;
    let files: Vec<(String, PathBuf, PathBuf)> = manifest
        .source
        .iter()
        .flat_map(|source| source.files.iter().map(move |file| (source, file)))
        // LibreOffice would read a csv with its own rules, not those of
        // §9.4: no oracle (user decision, 5.15).
        .filter(|(_, file)| {
            !Path::new(&file.path)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"))
        })
        .filter_map(|(source, file)| {
            Some((
                format!("{}/{}", source.name, file.path),
                target(&root.join("files"), source, &file.path)?,
                target(&work.join("csv"), source, &file.path)?,
            ))
        })
        .collect();
    if let Some((name, path, _)) = files.iter().find(|(_, path, _)| !path.is_file()) {
        return Err(format!(
            "{name} is missing from {}: run `cargo xtask corpus fetch`",
            path.display()
        ));
    }
    let next = AtomicUsize::new(0);
    let outcomes = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for worker in 0..8 {
            let (files, next, outcomes, soffice) = (&files, &next, &outcomes, &soffice);
            scope.spawn(move || {
                let profile = work.join(format!("profile-{worker}"));
                if let Err(error) = prepare_profile(&profile) {
                    eprintln!("{error}");
                    return;
                }
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some((name, path, csv)) = files.get(at) else {
                        break;
                    };
                    let outcome = convert(soffice, &profile, path, csv)
                        .and_then(|()| compare_file(path, csv));
                    eprintln!("{}/{} {name}", at + 1, files.len());
                    outcomes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((at, outcome));
                }
            });
        }
    });
    let mut outcomes = outcomes
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    outcomes.sort_by_key(|(at, _)| *at);
    let (summary, text) = render(
        outcomes
            .into_iter()
            .map(|(at, outcome)| (files[at].0.as_str(), outcome)),
    );
    std::fs::write(report, format!("{summary}\n\n{text}"))
        .map_err(|error| format!("{}: {error}", report.display()))?;
    println!("{summary}\nreport: {}", report.display());
    Ok(())
}

type Outcome = Result<Vec<SheetFinding>, String>;

/// The counts and the text of the report, from the outcome of each file in
/// the order of the manifest.
fn render<'a>(outcomes: impl ExactSizeIterator<Item = (&'a str, Outcome)>) -> (String, String) {
    let files = outcomes.len();
    let (mut differing, mut differences, mut in_formulas, mut uncomparable, mut no_csv) =
        (0, 0, 0, 0, 0);
    let mut not_compared = String::new();
    let mut text = String::new();
    for (name, outcome) in outcomes {
        match outcome {
            Err(error) => {
                let _ = writeln!(not_compared, "{name}: {error}");
            }
            Ok(findings) if findings.is_empty() => {}
            Ok(findings) => {
                differing += 1;
                let _ = writeln!(text, "{name}");
                for line in findings {
                    let (sheet, finding, formula) = match line {
                        SheetFinding::NoCsv(sheet) => {
                            no_csv += 1;
                            let _ = writeln!(text, "  {sheet}: no csv");
                            continue;
                        }
                        SheetFinding::Cell {
                            sheet,
                            finding,
                            formula,
                        } => (sheet, finding, formula),
                    };
                    let mark = match (finding.comparable, formula) {
                        (false, _) => {
                            uncomparable += 1;
                            "(not comparable) "
                        }
                        (true, true) => {
                            in_formulas += 1;
                            "(formula) "
                        }
                        (true, false) => {
                            differences += 1;
                            ""
                        }
                    };
                    let _ = writeln!(
                        text,
                        "  {mark}{sheet}!{}: {} | {:?}",
                        a1(finding.row, finding.column),
                        finding.ours,
                        finding.theirs
                    );
                }
            }
        }
    }
    let not_compared_count = not_compared.lines().count();
    let summary = format!(
        "{files} files, {not_compared_count} not compared, {differing} with findings: \
         {differences} differences, {in_formulas} in Cells with a Formula, \
         {uncomparable} not comparable, {no_csv} Sheets without csv"
    );
    let _ = write!(text, "\nNot compared:\n{not_compared}");
    (summary, text)
}

/// Converts the workbook at `path` into one csv per Sheet in the folder
/// `csv`, with `LibreOffice` in en-US through its own `profile`. A folder
/// already complete is kept.
fn convert(soffice: &str, profile: &Path, path: &Path, csv: &Path) -> Result<(), String> {
    let done = csv.join(".done");
    if done.is_file() {
        return Ok(());
    }
    let _ = std::fs::remove_dir_all(csv);
    std::fs::create_dir_all(csv).map_err(|error| error.to_string())?;
    run(soffice, profile, CSV_FILTER, path, csv)?;
    std::fs::write(done, "").map_err(|error| error.to_string())
}

/// Writes the settings of a `LibreOffice` profile in the folder `profile`.
/// Written before each run: `LibreOffice` rewrites the file.
pub fn prepare_profile(profile: &Path) -> Result<(), String> {
    std::fs::create_dir_all(profile.join("user"))
        .and_then(|()| std::fs::write(profile.join("user/registrymodifications.xcu"), SETTINGS))
        .map_err(|error| format!("{}: {error}", profile.display()))
}

/// Converts the workbook at `path` with the export `filter` of `soffice`
/// into the folder `out`, through its own `profile`; killed after
/// `TIMEOUT`.
pub fn run(
    soffice: &str,
    profile: &Path,
    filter: &str,
    path: &Path,
    out: &Path,
) -> Result<(), String> {
    let mut command = Command::new(soffice);
    // On Unix soffice leads a process group of its own, so a timeout kills
    // the process it starts too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .arg(format!("-env:UserInstallation={}", file_url(profile)?))
        .args(["--headless", "--convert-to", filter, "--outdir"])
        .arg(file_url(out)?)
        .arg(file_url(path)?)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("soffice: {error}"))?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            if !status.success() {
                return Err(format!("LibreOffice: {status}"));
            }
            break;
        }
        if started.elapsed() > TIMEOUT {
            // soffice starts a process of its own: the whole tree goes.
            let pid = child.id().to_string();
            let tree = if cfg!(windows) {
                Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &pid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
            } else {
                Command::new("kill")
                    .args(["-KILL", "--", &format!("-{pid}")])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
            };
            drop(tree);
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "LibreOffice: no output after {} s",
                TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

/// The csv export of every Sheet: `,`, `"`, UTF-8, from line 1, Values not
/// as shown, one file per Sheet.
const CSV_FILTER: &str =
    "csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,false,false,false,-1";

/// How long a conversion may take: some files of the corpus are built to
/// exhaust a reader.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// The settings of a profile: the en-US locale, for numbers with a decimal
/// point and dates as `MM/DD/YYYY`, and Formulas never computed again on
/// load (1), so the csv holds the Cached Results of the file.
const SETTINGS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<item oor:path="/org.openoffice.Setup/L10N"><prop oor:name="ooSetupSystemLocale" oor:op="fuse"><value>en-US</value></prop></item>
<item oor:path="/org.openoffice.Setup/L10N"><prop oor:name="ooLocale" oor:op="fuse"><value>en-US</value></prop></item>
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="OOXMLRecalcMode" oor:op="fuse"><value>1</value></prop></item>
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="ODFRecalcMode" oor:op="fuse"><value>1</value></prop></item>
</oor:items>
"#;

/// The findings of every Sheet of the workbook at `path`, with the name of
/// their Sheet. `LibreOffice` names the csv of a Sheet `<stem>-<Sheet>.csv`.
fn compare_file(path: &Path, csv: &Path) -> Outcome {
    let ours = |error: cellstream::Error| format!("cellstream: {error}");
    let mut reader = open_path(path, ReadOptions::default()).map_err(ours)?;
    let names: Vec<String> = reader
        .sheets()
        .map_err(ours)?
        .iter()
        .map(|sheet| sheet.name().to_owned())
        .collect();
    let stem = path
        .file_stem()
        .map_or_default(|stem| stem.to_string_lossy().into_owned());
    let mut findings = Vec::new();
    for (at, name) in names.iter().enumerate() {
        let file = csv.join(format!("{stem}-{name}.csv"));
        let Ok(text) = std::fs::read_to_string(&file) else {
            findings.push(SheetFinding::NoCsv(name.clone()));
            continue;
        };
        let mut comparison = SheetComparison::new(text.trim_start_matches('\u{feff}'));
        // A Cell with a Formula may differ because LibreOffice computes it
        // again: the report marks it.
        let mut formulas = BTreeSet::new();
        reader.select_sheet(at).map_err(ours)?;
        while let Some(row) = reader.next_row().map_err(ours)? {
            for (column, cell) in row.cells() {
                comparison.cell(row.index(), column, &cell.value());
                if cell.formula().is_some() {
                    formulas.insert((row.index() as usize, usize::from(column)));
                }
            }
        }
        findings.extend(comparison.finish().into_iter().map(|finding| {
            let formula = formulas.contains(&(finding.row, finding.column));
            SheetFinding::Cell {
                sheet: name.clone(),
                finding,
                formula,
            }
        }));
    }
    Ok(findings)
}

/// A line of the report for a file.
enum SheetFinding {
    /// A Cell that differs or cannot be compared, with its Sheet and
    /// whether it has a Formula.
    Cell {
        sheet: String,
        finding: Finding,
        formula: bool,
    },
    /// A Sheet `LibreOffice` wrote no csv for.
    NoCsv(String),
}

/// The URL `LibreOffice` reads for a local path: a bare path with `%` in
/// its name would be decoded as a URL.
fn file_url(path: &Path) -> Result<String, String> {
    let absolute = std::path::absolute(path).map_err(|error| error.to_string())?;
    let text = absolute.to_string_lossy().replace('\\', "/");
    let mut url = "file:///".to_owned();
    for byte in text.trim_start_matches('/').bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    Ok(url)
}

/// `B3` for row 2, column 1.
fn a1(row: usize, column: usize) -> String {
    let mut letters = Vec::new();
    let mut column = column + 1;
    while column > 0 {
        let rest = (column - 1) % 26;
        letters.push(char::from(b'A' + u8::try_from(rest).unwrap_or(0)));
        column = (column - 1) / 26;
    }
    letters.iter().rev().collect::<String>() + &(row + 1).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cellstream::{DateTime, Duration};

    fn compare(cells: &[(u32, u16, Value<'_>)], csv: &str) -> Vec<Finding> {
        let mut comparison = SheetComparison::new(csv);
        for (row, column, value) in cells {
            comparison.cell(*row, *column, value);
        }
        comparison.finish()
    }

    fn difference(row: usize, column: usize, ours: &str, theirs: &str) -> Finding {
        Finding {
            row,
            column,
            ours: ours.to_owned(),
            theirs: theirs.to_owned(),
            comparable: true,
        }
    }

    #[test]
    fn a_string_must_be_its_field() {
        let cells = [(0, 0, Value::String("same")), (0, 1, Value::String("ours"))];
        assert_eq!(
            compare(&cells, "same,theirs\r\n"),
            [difference(0, 1, "String(\"ours\")", "theirs")]
        );
    }

    #[test]
    fn a_number_must_be_its_field_at_15_significant_digits() {
        // LibreOffice writes 2^53 + 1 and the smallest normal number this way.
        let cells = [
            (0, 0, Value::Number(9_007_199_254_740_993.0)),
            (0, 1, Value::Number(2.225_073_858_507_201e-308)),
            (0, 2, Value::Number(-7.25)),
            (0, 3, Value::Number(1e-7)),
            (0, 4, Value::Number(0.1)),
            (0, 5, Value::Number(1.5)),
        ];
        assert_eq!(
            compare(
                &cells,
                "9.00719925474099E+015,2.2250738585072E-308,-7.25,0.0000001,0.2,text\r\n"
            ),
            [
                difference(0, 4, "Number(0.1)", "0.2"),
                difference(0, 5, "Number(1.5)", "text"),
            ]
        );
    }

    #[test]
    fn a_number_is_its_percentage_or_its_field_rounded_another_way() {
        let cells = [
            (0, 0, Value::Number(0.625_722_477_979_175_6)),
            (0, 1, Value::Number(-0.342)),
            // Rust rounds the 15th digit down, LibreOffice up.
            (0, 2, Value::Number(5_830.830_000_000_315)),
            (0, 3, Value::Number(0.342)),
        ];
        assert_eq!(
            compare(
                &cells,
                "62.5722477979176%,-34.2%,5830.83000000032,34.3%\r\n"
            ),
            [difference(0, 3, "Number(0.342)", "34.3%")]
        );
    }

    #[test]
    fn a_bool_is_true_or_1_and_false_or_0() {
        let cells = [
            (0, 0, Value::Bool(true)),
            (0, 1, Value::Bool(true)),
            (0, 2, Value::Bool(false)),
            (0, 3, Value::Bool(false)),
            (0, 4, Value::Bool(true)),
        ];
        assert_eq!(
            compare(&cells, "TRUE,1,FALSE,0,0\r\n"),
            [difference(0, 4, "Bool(true)", "0")]
        );
    }

    #[test]
    fn an_error_value_is_its_code_or_its_name_in_italian() {
        let cells = [
            (0, 0, Value::Error(ErrorValue::Value)),
            (0, 1, Value::Error(ErrorValue::Value)),
            (0, 2, Value::Error(ErrorValue::Ref)),
            (0, 3, Value::Error(ErrorValue::Name)),
            (0, 4, Value::Error(ErrorValue::Na)),
            (0, 5, Value::Error(ErrorValue::Null)),
            (0, 6, Value::Error(ErrorValue::GettingData)),
            (0, 7, Value::Error(ErrorValue::Num)),
        ];
        assert_eq!(
            compare(
                &cells,
                "#VALUE!,#VALORE!,#RIF!,#NOME?,#N/D,#NULL!,Err:515,#N/D\r\n"
            ),
            [difference(0, 7, "Error(Num)", "#N/D")]
        );
    }

    fn date(year: u16, month: u8, day: u8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    #[test]
    fn a_date_is_its_day_in_the_forms_of_libreoffice() {
        let cells = [
            (0, 0, Value::Date(date(2024, 3, 1))),
            (0, 1, Value::Date(date(2024, 3, 1))),
            (0, 2, Value::Date(date(2024, 3, 1))),
            // LibreOffice has no 1900-02-29: before serial 61 it shows the
            // day before.
            (0, 3, Value::Date(date(1900, 1, 1))),
            (0, 4, Value::Date(date(1900, 2, 28))),
            (0, 5, Value::Date(date(1900, 3, 1))),
            (0, 6, Value::Date(date(2024, 3, 1))),
            (0, 7, Value::Date(date(2024, 3, 1))),
            (0, 8, Value::Date(date(2024, 3, 1))),
        ];
        assert_eq!(
            compare(
                &cells,
                "03/01/2024,2024-03-01,03/01/2024 00:00:00,12/31/1899,1900-02-27,02/28/1900,\
                 03/02/2024,45352,1. März 2024\r\n"
            ),
            [
                difference(
                    0,
                    5,
                    "Date(Date { year: 1900, month: 3, day: 1 })",
                    "02/28/1900"
                ),
                difference(
                    0,
                    6,
                    "Date(Date { year: 2024, month: 3, day: 1 })",
                    "03/02/2024"
                ),
                difference(0, 7, "Date(Date { year: 2024, month: 3, day: 1 })", "45352"),
                Finding {
                    comparable: false,
                    ..difference(
                        0,
                        8,
                        "Date(Date { year: 2024, month: 3, day: 1 })",
                        "1. März 2024"
                    )
                },
            ]
        );
    }

    #[test]
    fn a_date_time_is_its_moment_to_the_second() {
        let moment = |second, microsecond| {
            Value::DateTime(DateTime::new(date(2024, 3, 1), 13, 45, second, microsecond).unwrap())
        };
        let cells = [
            (0, 0, moment(30, 0)),
            (0, 1, moment(30, 400_000)),
            (0, 2, moment(30, 0)),
            (0, 3, moment(30, 0)),
            (0, 4, moment(30, 0)),
            (0, 5, moment(30, 0)),
        ];
        let ours = "DateTime(DateTime { date: Date { year: 2024, month: 3, day: 1 }, hour: 13, minute: 45, second: 30, microsecond: 0 })";
        assert_eq!(
            compare(
                &cells,
                "03/01/2024 13:45:30,2024-03-01 13:45:30,03/01/2024 01:45:30 PM,\
                 03/01/2024 13:45:32,03/01/2024,13:45:30\r\n"
            ),
            [
                difference(0, 3, ours, "03/01/2024 13:45:32"),
                difference(0, 4, ours, "03/01/2024"),
                difference(0, 5, ours, "13:45:30"),
            ]
        );
    }

    #[test]
    fn a_duration_is_its_span_to_the_second() {
        let span = |seconds: i64| Value::Duration(Duration::from_micros(seconds * 1_000_000));
        let cells = [
            (0, 0, span(36 * 3600 + 30 * 60)),
            (0, 1, span(-3600)),
            (0, 2, span(13 * 3600 + 45 * 60)),
            // A day and an hour, shown as a moment from 1899-12-30.
            (0, 3, span(25 * 3600)),
            (0, 4, span(3600)),
        ];
        assert_eq!(
            compare(
                &cells,
                "36:30:00,-01:00:00,01:45:00 PM,12/31/1899 01:00:00,01:00:01\r\n"
            ),
            [difference(
                0,
                4,
                "Duration(Duration { micros: 3600000000 })",
                "01:00:01"
            )]
        );
    }

    #[test]
    fn a_path_reaches_libreoffice_as_a_url_with_its_percent_encoded() {
        let url = file_url(Path::new("/corpus/maldives%20august è.xls")).unwrap();
        assert!(
            url.starts_with("file:///")
                && url.ends_with("/corpus/maldives%2520august%20%C3%A8.xls"),
            "{url}"
        );
    }

    #[test]
    fn a_field_without_a_cell_is_a_difference_with_empty() {
        let cells = [(0, 0, Value::String("a, \"b\"\nc")), (1, 0, Value::Empty)];
        assert_eq!(
            compare(&cells, "\"a, \"\"b\"\"\nc\",,\r\n,lost\r\n,\r\n"),
            [difference(1, 1, "Empty", "lost")]
        );
    }
}
