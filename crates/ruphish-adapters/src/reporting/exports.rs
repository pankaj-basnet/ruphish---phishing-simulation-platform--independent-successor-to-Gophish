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

fn recipients(a: &Analysis, recipients: &[Recipient<Person>]) -> Vec<Vec<String>> {
    let mut rows = vec![
        vec![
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
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    ];
    rows.extend(recipients.iter().map(|r| {
        let person = &r.subject;
        let mut v = vec![
            person.id.to_string(),
            person.email.clone(),
            person.name.clone(),
            r.delivery.as_str().into(),
        ];
        v.extend(r.counts.iter().enumerate().map(|(i, count)| {
            if i == 1 && !a.track_opens {
                "Not tracked".into()
            } else {
                count.to_string()
            }
        }));
        v.extend([
            person.first_name.clone(),
            person.last_name.clone(),
            person.position.clone(),
            date(Some(r.send_date)),
            date(r.modified_date),
        ]);
        v
    }));
    rows
}
fn events(events: &[Event<Addressed>]) -> Vec<Vec<String>> {
    let mut rows = vec![
        vec![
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
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    ];
    rows.extend(events.iter().map(|e| {
        let client = e.subject.client;
        vec![
            e.id.to_string(),
            e.subject
                .recipient_id
                .map(|v| v.to_string())
                .unwrap_or_default(),
            e.subject.email.clone(),
            e.time.clone(),
            e.kind.label().into(),
            e.source.as_str().into(),
            e.password_present
                .map(|v| v.to_string())
                .unwrap_or_default(),
            e.edited.to_string(),
            client.map(|c| c.browser.key()).unwrap_or_default().into(),
            client.map(|c| c.os.key()).unwrap_or_default().into(),
            client.map(|c| c.device.key()).unwrap_or_default().into(),
        ]
    }));
    rows
}
pub(crate) fn generate(
    a: Analysis,
    f: &Filter,
    format: &str,
    scope: &str,
) -> Result<Download, Error> {
    let Some((recipient_rows, event_rows)) = a.rows.identified() else {
        return Err(Error::Invalid("export_pseudonymous_unavailable".into()));
    };
    if format == "csv" {
        let mut writer = csv::Writer::from_writer(Vec::new());
        let rows = if scope == "events" {
            events(event_rows)
        } else {
            recipients(&a, recipient_rows)
        };
        for row in rows {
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
        vec!["Recipient search".into(), f.search.clone()],
        vec![
            "Selected recipient IDs".into(),
            f.recipients
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
        ],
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
            format!("{name} unique recipients"),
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
        "Filtered recipient rows".into(),
        a.recipient_total.to_string(),
    ]);
    let mut sheets = vec![("Summary", summary)];
    if scope != "events" {
        sheets.push(("Recipients", recipients(&a, recipient_rows)));
    }
    if scope != "recipients" {
        sheets.push(("Events", events(event_rows)));
    }
    for (name, rows) in sheets {
        let sheet = book
            .add_worksheet_with_constant_memory()
            .map_err(|_| Error::Internal)?;
        sheet.set_name(name).map_err(|_| Error::Internal)?;
        sheet.set_freeze_panes(1, 0).map_err(|_| Error::Internal)?;
        for (i, row) in rows.iter().enumerate() {
            for (j, text) in row.iter().enumerate() {
                let numeric = match name {
                    "Recipients" => i > 0 && (j == 0 || (4..=8).contains(&j)),
                    "Events" => i > 0 && j <= 1,
                    "Summary" => j == 1 && (matches!(i, 1..=5) || i >= 9),
                    _ => false,
                };
                if numeric && let Ok(number) = text.parse::<f64>() {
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
