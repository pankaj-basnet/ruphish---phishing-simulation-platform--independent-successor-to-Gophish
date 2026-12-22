//! Spreadsheet output from an authorized, immutable analysis snapshot.
use crate::resources::protect_formula;
use ruphish_application::{reporting::*, resources::Error};

/// UTC seconds as a cell; Go zero time and unrepresentable values stay blank.
fn date(seconds: Option<i64>) -> String {
    use ruphish_application::datetime;
    seconds
        .and_then(|seconds| datetime::from_seconds(seconds).ok())
        .filter(|value| *value != datetime::ZERO_TIMESTAMP)
        .map(datetime::utc)
        .unwrap_or_default()
}

/// One worksheet, or the whole of a CSV file.
struct Table {
    name: &'static str,
    rows: Vec<Vec<String>>,
    /// Which cells, by row and column, hold numbers; every other cell is text.
    numeric: fn(usize, usize) -> bool,
}
impl Table {
    fn new(
        name: &'static str,
        header: &[&str],
        rows: impl Iterator<Item = Vec<String>>,
        numeric: fn(usize, usize) -> bool,
    ) -> Self {
        let header = header.iter().map(|&column| column.to_owned()).collect();
        Self {
            name,
            rows: std::iter::once(header).chain(rows).collect(),
            numeric,
        }
    }
}

/// The scope's tables in workbook order, building only those requested.
fn tables(
    scope: &str,
    activity: impl FnOnce() -> Table,
    events: impl FnOnce() -> Table,
) -> Vec<Table> {
    let activity = (scope != "events").then(activity);
    let events = (scope != "recipients").then(events);
    activity.into_iter().chain(events).collect()
}

/// Delivery state and event counts, without who they belong to.
fn activity<S>(track_opens: bool, r: &Recipient<S>) -> Vec<String> {
    let mut cells = vec![r.delivery.as_str().to_owned()];
    cells.extend(r.counts.iter().enumerate().map(|(i, count)| {
        if i == 1 && !track_opens {
            "Not tracked".into()
        } else {
            count.to_string()
        }
    }));
    cells
}

/// What an event records, without who or which client it belongs to.
fn observation<S>(e: &Event<S>) -> [String; 5] {
    [
        e.time.clone(),
        e.kind.label().into(),
        e.source.as_str().into(),
        e.password_present
            .map(|v| v.to_string())
            .unwrap_or_default(),
        e.edited.to_string(),
    ]
}

fn recipients(track_opens: bool, recipients: &[Recipient<Person>]) -> Table {
    Table::new(
        "Recipients",
        &[
            "Recipient ID",
            "Email",
            "Name",
            "Delivery",
            "Accepted events",
            "Open events",
            "Click events",
            "Submission events",
            "Report events",
            "First Name",
            "Last Name",
            "Position",
            "Send Date (UTC)",
            "Modified Date (UTC)",
        ],
        recipients.iter().map(|r| {
            let person = &r.subject;
            let mut cells = vec![
                person.id.to_string(),
                person.email.clone(),
                person.name.clone(),
            ];
            cells.extend(activity(track_opens, r));
            cells.extend([
                person.first_name.clone(),
                person.last_name.clone(),
                person.position.clone(),
                date(Some(r.send_date)),
                date(r.modified_date),
            ]);
            cells
        }),
        |row, column| row > 0 && (column == 0 || (4..=8).contains(&column)),
    )
}

fn events(events: &[Event<Addressed>]) -> Table {
    Table::new(
        "Events",
        &[
            "Event ID",
            "Recipient ID",
            "Email",
            "Time (UTC)",
            "Event",
            "Source",
            "Password present",
            "Edited",
            "Browser",
            "Operating system",
            "Device",
        ],
        events.iter().map(|e| {
            let client = e.subject.client;
            let mut cells = vec![
                e.id.to_string(),
                e.subject
                    .recipient_id
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                e.subject.email.clone(),
            ];
            cells.extend(observation(e));
            cells.extend([
                client.map(|c| c.browser.key()).unwrap_or_default().into(),
                client.map(|c| c.os.key()).unwrap_or_default().into(),
                client.map(|c| c.device.key()).unwrap_or_default().into(),
            ]);
            cells
        }),
        |row, column| row > 0 && column <= 1,
    )
}

fn participants(track_opens: bool, participants: &[Recipient<Pseudonym>]) -> Table {
    Table::new(
        "Participants",
        &[
            "Participant",
            "Participant reference",
            "Delivery",
            "Accepted events",
            "Open events",
            "Click events",
            "Submission events",
            "Report events",
            "Send Date (UTC)",
            "Modified Date (UTC)",
        ],
        participants.iter().map(|r| {
            let mut cells = vec![r.subject.label(), r.subject.reference.as_str().to_owned()];
            cells.extend(activity(track_opens, r));
            cells.extend([date(Some(r.send_date)), date(r.modified_date)]);
            cells
        }),
        |row, column| row > 0 && (3..=7).contains(&column),
    )
}

/// Campaign-wide events have no participant and leave both of its cells blank.
fn participant_events(events: &[Event<Option<Pseudonym>>]) -> Table {
    Table::new(
        "Events",
        &[
            "Event ID",
            "Participant",
            "Participant reference",
            "Time (UTC)",
            "Event",
            "Source",
            "Password present",
            "Edited",
        ],
        events.iter().map(|e| {
            let subject = e.subject.as_ref();
            let mut cells = vec![
                e.id.to_string(),
                subject.map(Pseudonym::label).unwrap_or_default(),
                subject
                    .map(|p| p.reference.as_str().to_owned())
                    .unwrap_or_default(),
            ];
            cells.extend(observation(e));
            cells
        }),
        |row, column| row > 0 && column == 0,
    )
}

/// The snapshot's selection and totals, naming participants as its reporting mode does.
fn summary(a: &Analysis, f: &Filter) -> Table {
    let (noun, search, selected, selection) = match &a.rows {
        Rows::Identified { .. } => (
            "recipient",
            "Recipient search",
            "Selected recipient IDs",
            f.recipients
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
        ),
        Rows::Pseudonymous { .. } => (
            "participant",
            "Participant search",
            "Selected participant references",
            f.participants
                .iter()
                .map(|reference| reference.as_str().to_owned())
                .collect(),
        ),
    };
    let mut summary = vec![
        vec!["Campaign".into(), a.name.clone()],
        vec!["Campaign ID".into(), a.id.to_string()],
        vec!["Snapshot (UTC Unix seconds)".into(), a.as_of.to_string()],
        vec!["Audience".into(), a.audience.to_string()],
        vec![
            "From (inclusive UTC seconds)".into(),
            f.from.map(|v| v.to_string()).unwrap_or_default(),
        ],
        vec![
            "Until (exclusive UTC seconds)".into(),
            f.until.map(|v| v.to_string()).unwrap_or_default(),
        ],
        vec![search.into(), f.search.clone()],
        vec![selected.into(), selection.join(",")],
        vec![
            "Event filter".into(),
            f.event
                .iter()
                .map(|kind| kind.label())
                .collect::<Vec<_>>()
                .join(", "),
        ],
        vec![
            "Source filter".into(),
            f.source
                .map(ruphish_domain::reporting::Source::as_str)
                .unwrap_or_default()
                .into(),
        ],
    ];
    for (index, name) in ["Accepted", "Opened", "Clicked", "Submitted", "Reported"]
        .iter()
        .enumerate()
    {
        summary.push(vec![
            format!("{name} unique {noun}s"),
            if index == 1 && !a.track_opens {
                "Not tracked".into()
            } else {
                a.unique[index].to_string()
            },
        ]);
        summary.push(vec![
            format!("{name} total events"),
            if index == 1 && !a.track_opens {
                "Not tracked".into()
            } else {
                a.totals[index].to_string()
            },
        ]);
    }
    summary.push(vec![
        "Filtered event rows".into(),
        a.event_total.to_string(),
    ]);
    summary.push(vec![
        format!("Filtered {noun} rows"),
        a.recipient_total.to_string(),
    ]);
    Table {
        name: "Summary",
        rows: summary,
        numeric: |row, column| column == 1 && (matches!(row, 1..=5) || row >= 9),
    }
}

pub(crate) fn generate(
    a: Analysis,
    f: &Filter,
    format: &str,
    scope: &str,
) -> Result<Download, Error> {
    let tables = match &a.rows {
        Rows::Identified {
            recipients: people,
            events: observed,
        } => tables(
            scope,
            || recipients(a.track_opens, people),
            || events(observed),
        ),
        Rows::Pseudonymous {
            participants: people,
            events: observed,
        } => tables(
            scope,
            || participants(a.track_opens, people),
            || participant_events(observed),
        ),
    };
    if format == "csv" {
        // The caller admits one table per CSV file.
        let mut writer = csv::Writer::from_writer(Vec::new());
        for row in tables.iter().flat_map(|table| &table.rows) {
            writer
                .write_record(row.iter().map(|s| protect_formula(s)))
                .map_err(|_| Error::Internal)?;
        }
        let bytes = writer.into_inner().map_err(|_| Error::Internal)?;
        return Ok(Download {
            content_type: "text/csv; charset=utf-8",
            extension: "csv",
            bytes,
        });
    }
    let mut book = rust_xlsxwriter::Workbook::new();
    for table in std::iter::once(summary(&a, f)).chain(tables) {
        let sheet = book
            .add_worksheet_with_constant_memory()
            .map_err(|_| Error::Internal)?;
        sheet.set_name(table.name).map_err(|_| Error::Internal)?;
        sheet.set_freeze_panes(1, 0).map_err(|_| Error::Internal)?;
        for (i, row) in table.rows.iter().enumerate() {
            for (j, text) in row.iter().enumerate() {
                if (table.numeric)(i, j)
                    && let Ok(number) = text.parse::<f64>()
                {
                    sheet
                        .write_number(i as u32, j as u16, number)
                        .map_err(|_| Error::Internal)?;
                } else {
                    // Explicit string cells never become spreadsheet formulas.
                    sheet
                        .write_string(i as u32, j as u16, text)
                        .map_err(|_| Error::Invalid("export_cell_too_large".into()))?;
                }
            }
        }
    }
    let bytes = book.save_to_buffer().map_err(|_| Error::Internal)?;
    Ok(Download {
        content_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        extension: "xlsx",
        bytes,
    })
}
