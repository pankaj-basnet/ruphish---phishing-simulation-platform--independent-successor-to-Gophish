//! Legacy campaign routes with explicit mutation permissions and additive UI metadata.

mod directory;
mod drafts;

use crate::attribution::Lookup;

use crate::response::stored_date as date;
use crate::{
    auth::{AuthState, Context, Rejection, failure},
    resources::{encode, error, response},
};
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use ruphish_application::{
    campaign as app,
    resources::{Error, Kind},
};
use ruphish_contracts::campaign as wire;
use ruphish_contracts::campaign::details;
use ruphish_contracts::campaign::reads;
use ruphish_contracts::campaign::workflow;
use ruphish_contracts::common::Timestamp;
use ruphish_contracts::errors::ErrorCode;
use ruphish_contracts::resources::details as resource;
fn now() -> i64 {
    ruphish_application::datetime::now().as_second()
}
const MAX_REQUEST_BYTES: usize = 1024 * 1024;

pub(crate) fn routes() -> Router<AuthState> {
    Router::new()
        .merge(drafts::routes())
        .route("/api/campaigns/directory", get(directory::list))
        .route("/api/campaigns", get(slash).post(slash))
        .route("/api/campaigns/", get(list).post(create))
        .route("/api/campaigns/prepare", post(prepare))
        .route("/api/campaigns/test", post(test))
        .route("/api/campaigns/{id}/draft", get(duplicate))
        .route("/api/campaigns/summary", get(summaries))
        .route("/api/campaigns/overview", get(overview))
        .route("/api/campaigns/{id}", get(read).delete(delete))
        .route("/api/campaigns/{id}/summary", get(summary))
        .route("/api/campaigns/{id}/context", get(context))
        .route("/api/campaigns/{id}/complete", post(complete))
        .route("/api/campaigns/{id}/pause", post(pause))
        .route("/api/campaigns/{id}/resume", post(resume))
        .route("/api/campaigns/{id}/delivery", get(deliveries))
        .route(
            "/api/campaigns/{id}/delivery/{result}/attempts",
            get(delivery_attempts),
        )
        .route("/api/campaigns/{id}/delivery/{result}", post(resolve))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}
async fn slash(context: Context) -> Result<Response, Rejection> {
    context.api(None).await?;
    Ok((
        StatusCode::MOVED_PERMANENTLY,
        [(
            header::LOCATION,
            format!(
                "/api/campaigns/{}",
                context
                    .uri
                    .query()
                    .map(|s| format!("?{s}"))
                    .unwrap_or_default()
            ),
        )],
    )
        .into_response())
}
fn encode_result(r: &app::RecipientResult, progress: &app::Progress) -> details::Recipient {
    use crate::response::seconds_date;
    details::Recipient {
        id: r.rid.clone(),
        recipient: crate::resources::recipient(&r.recipient),
        status: progress.status.into(),
        reported: progress.evidence.reported,
        send_date: seconds_date(progress.send_date),
        modified_date: progress.modified_date.and_then(seconds_date),
    }
}
fn encode_participant(
    p: &app::ParticipantResult,
    progress: &app::Progress,
) -> details::Participant {
    use crate::response::seconds_date;
    details::Participant {
        participant: crate::reporting::pseudonym(&p.participant),
        status: progress.status.into(),
        reported: progress.evidence.reported,
        send_date: seconds_date(progress.send_date),
        modified_date: progress.modified_date.and_then(seconds_date),
    }
}
fn encode_audience(c: &app::Campaign, now: i64) -> Result<details::Audience, Rejection> {
    let progress = c.progress(now);
    let of = |member: i64| progress.get(&member).ok_or_else(|| error(Error::Internal));
    Ok(match &c.audience {
        app::Audience::Identified { recipients, events } => details::Audience::Identified {
            results: recipients
                .iter()
                .map(|r| Ok(encode_result(r, of(r.id)?)))
                .collect::<Result<_, Rejection>>()?,
            timeline: events
                .iter()
                .map(|e| details::Event {
                    client: e.client,
                    campaign_id: c.id,
                    email: e.email.clone(),
                    time: date(&e.time),
                    message: e.message.clone(),
                    details: e.details.clone(),
                })
                .collect(),
            groups: None,
        },
        app::Audience::Pseudonymous {
            participants,
            events,
        } => details::Audience::Pseudonymous {
            participants: participants
                .iter()
                .map(|p| Ok(encode_participant(p, of(p.participant.number)?)))
                .collect::<Result<_, Rejection>>()?,
            timeline: events
                .iter()
                .map(|e| details::ParticipantEvent {
                    campaign_id: c.id,
                    participant: e.participant.as_ref().map(crate::reporting::pseudonym),
                    time: date(&e.time),
                    message: e.message.clone(),
                    details: e.details.clone(),
                })
                .collect(),
        },
    })
}
fn attributions(
    c: &app::Campaign,
) -> impl Iterator<Item = &ruphish_application::attribution::Attribution> {
    std::iter::once(&c.attribution).chain(
        c.resources
            .iter()
            .chain(c.groups.iter())
            .map(|r| &r.attribution),
    )
}
fn metadata(c: &app::Campaign, lookup: &Lookup) -> details::Metadata {
    details::Metadata {
        attribution: lookup.resolve(&c.attribution),
        track_opens: c.policy.as_ref().is_none_or(|p| p.track_opens),
        id: c.id,
        name: c.name.clone(),
        status: c.status,
        created_date: date(&c.created),
        launch_date: date(&c.launch),
        send_by_date: date(&c.send_by),
        completed_date: date(&c.completed),
    }
}
fn encode_campaign(
    c: &app::Campaign,
    lookup: &Lookup,
    now: i64,
) -> Result<details::Campaign, Rejection> {
    let (mut template, mut page, mut smtp) = (None, None, None);
    for r in &c.resources {
        let resource::Resource { metadata, content } = encode(r, lookup);
        match content {
            resource::Content::Template(content) => {
                template = Some(resource::Resource { metadata, content })
            }
            resource::Content::Page(content) => {
                page = Some(resource::Resource { metadata, content })
            }
            resource::Content::Profile(content) => {
                smtp = Some(resource::Resource { metadata, content })
            }
            _ => return Err(error(Error::Internal)),
        }
    }
    Ok(details::Campaign {
        metadata: metadata(c, lookup),
        url: c.url.clone(),
        template: template.ok_or_else(|| error(Error::Internal))?,
        page: page.ok_or_else(|| error(Error::Internal))?,
        smtp: smtp.ok_or_else(|| error(Error::Internal))?,
        audience: encode_audience(c, now)?,
    })
}
fn encode_summary(c: &app::Campaign, lookup: &Lookup, now: i64) -> details::Summary {
    let progress = c.progress(now);
    let [sent, opened, clicked, submitted, reported] = app::progression(&progress);
    // Delivery problems stay counted when the recipient also has engagement events.
    let failed = progress
        .values()
        .filter(|p| p.delivery.is_problem())
        .count();
    details::Summary {
        metadata: metadata(c, lookup),
        reporting_mode: c.audience.mode(),
        stats: details::Counts {
            total: progress.len(),
            sent,
            opened,
            clicked,
            submitted_data: submitted,
            email_reported: reported,
            error: failed,
        },
    }
}
fn decode(context: &Context, bytes: &[u8]) -> Result<app::Create, Rejection> {
    let input: wire::Create = ruphish_contracts::common::decode_request(bytes, MAX_REQUEST_BYTES)
        .map_err(|_| {
        failure(
            StatusCode::BAD_REQUEST,
            ErrorCode::RequestInvalid,
            "Invalid JSON structure",
        )
    })?;
    command(context, input)
}
fn command(context: &Context, input: wire::Create) -> Result<app::Create, Rejection> {
    use ruphish_application::validation::{Code, Report};
    let mut report = Report::default();
    for (conflict, absolute, local) in [
        (
            input.launch_date.is_some() && input.launch_local.is_some(),
            "launch_date",
            "launch_local.local",
        ),
        (
            input.send_by_date.is_some() && input.send_by_local.is_some(),
            "send_by_date",
            "send_by_local.local",
        ),
    ] {
        if conflict {
            for field in [absolute, local] {
                report.reject(
                    field,
                    Code::Invalid,
                    "Supply either an absolute or a local time for each schedule boundary",
                );
            }
        }
    }
    report.finish().map_err(|r| error(Error::Validation(r)))?;
    let idempotency = creation_key(context, &input)?;
    let select = |s: wire::ReviewedResource| app::Selection {
        id: s.id,
        revision: s.revision,
    };
    let timestamp = |t: Option<Timestamp>| t.map(|t| t.0.as_second());
    let p = input.policy.unwrap_or_default();
    let mut result = app::Create {
        learning_revision: input.learning_revision,
        name: input.name,
        groups: input.selection.groups.into_iter().map(select).collect(),
        template: select(input.selection.template),
        page: select(input.selection.page),
        profile: select(input.selection.smtp),
        url: input.url,
        launch: timestamp(input.launch_date),
        send_by: timestamp(input.send_by_date),
        policy: app::Overrides {
            track_opens: p.track_opens,
            redirect_url: p.redirect_url,
            learning_page_id: p.learning_page_id,
        },
        idempotency,
        reporting: input.reporting_mode,
    };
    for (local, target, field) in [
        (input.launch_local, &mut result.launch, "launch_local.local"),
        (
            input.send_by_local,
            &mut result.send_by,
            "send_by_local.local",
        ),
    ] {
        if let Some(local) = local {
            *target = Some(
                context
                    .campaigns()
                    .resolve_time(&local.local, &local.time_zone)
                    .map_err(|e| error(e.at(field)))?,
            );
        }
    }
    Ok(result)
}
fn launch_error(e: Error) -> Rejection {
    match e {
        Error::NotFound(kind) => {
            let message = if kind == "SMTP" {
                "Sending profile not found".into()
            } else {
                format!("{kind} not found")
            };
            let mut report = ruphish_application::validation::Report::default();
            let field = match kind {
                "SMTP" => "selection.smtp.id",
                "Template" => "selection.template.id",
                "Page" => "selection.page.id",
                "Group" => "selection.groups",
                "Learning page" => "policy.learning_page_id",
                _ => "url",
            };
            report.reject(
                field,
                ruphish_application::validation::Code::Unavailable,
                "Resource not found",
            );
            failure(
                StatusCode::BAD_REQUEST,
                ErrorCode::ResourceNotFound,
                &message,
            )
            .with_validation(&report)
        }
        other => error(other),
    }
}
async fn prepare(context: Context, body: Bytes) -> Result<Response, Rejection> {
    prepare_inner(context, body, false).await
}
async fn prepare_inner(context: Context, body: Bytes, draft: bool) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let input = decode(&context, &body)?;
    if draft && input.launch.is_some_and(|time| time < now()) {
        return Err(error(Error::DraftSchedulePast));
    }

    let p = context
        .campaigns()
        .prepare(user.identity, &input, now())
        .await
        .map_err(launch_error)?;
    let selected = |r: &ruphish_application::resources::Resource| workflow::ReviewedResource {
        id: r.id,
        name: r.name.clone(),
        revision: r.revision.to_string(),
    };
    let attributes =
        |r: &ruphish_application::resources::Recipient| workflow::RecipientAttributes {
            first_name: r.first_name.clone(),
            last_name: r.last_name.clone(),
            position: r.position.clone(),
        };
    let total: usize = p.groups.iter().map(|g| g.recipient_count).sum();
    let selection = workflow::Selection {
        groups: p
            .groups
            .iter()
            .map(|g| workflow::ReviewedResource {
                id: g.id,
                name: g.name.clone(),
                revision: g.revision.to_string(),
            })
            .collect(),
        template: selected(&p.template),
        page: selected(&p.page),
        smtp: selected(&p.profile),
    };
    let conflicts = p
        .conflicts
        .iter()
        .map(|(kept, discarded)| workflow::Conflict {
            email: kept.email.clone(),
            kept: attributes(kept),
            discarded: attributes(discarded),
        })
        .collect();
    let count = p.recipients.len();
    let conflict_count = p.conflict_count;
    let launch_date = p.launch;
    let policy = read_policy(&p.policy);
    let learning_revision = p.learning.as_ref().map(|r| r.revision.to_string());
    let warnings = if let ruphish_application::resources::Content::Page(page) = &p.page.content {
        crate::resources::warnings(
            context
                .resources()
                .page_warnings(&page.html)
                .await
                .map_err(error)?,
        )
    } else {
        Vec::new()
    };
    let preview = context
        .delivery()
        .review_campaign(p, input.url)
        .await
        .map_err(error)?;
    response(
        StatusCode::OK,
        &workflow::Review {
            learning_revision,
            warnings,
            total: count,
            duplicate_count: total - count,
            launch_date,
            send_by_date: input.send_by,
            selection,
            policy,
            reporting_mode: input.reporting,
            mailer_enabled: context.mailer_enabled(),
            conflict_count,
            conflicts,
            preview: workflow::Preview {
                subject: preview.subject,
                html: preview.html,
                text: preview.text,
                visible_sender: preview.visible_sender,
                transport_sender: preview.transport_sender,
            },
        },
        None,
    )
}

async fn create(context: Context, body: Bytes) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let input = decode(&context, &body)?;
    let now = now();
    let campaign = context
        .campaigns()
        .create(user.identity, input, now)
        .await
        .map_err(launch_error)?;
    let lookup = Lookup::from_identities(campaign.identities);
    let campaign = campaign.record;
    let mut value = encode_campaign(&campaign, &lookup, now)?;
    match &mut value.audience {
        details::Audience::Identified {
            timeline, groups, ..
        } => {
            timeline.clear();
            *groups = Some(
                campaign
                    .groups
                    .iter()
                    .map(|group| {
                        let resource::Resource { metadata, content } = encode(group, &lookup);
                        match content {
                            resource::Content::Group(content) => {
                                Ok(resource::Resource { metadata, content })
                            }
                            _ => Err(error(Error::Internal)),
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
        details::Audience::Pseudonymous { timeline, .. } => timeline.clear(),
    }
    response(StatusCode::CREATED, &value, None)
}
async fn list(context: Context) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let permit = context.campaign_list_permit()?;
    let rows = context
        .campaigns()
        .list(user.identity)
        .await
        .map_err(error)?;
    let lookup = Lookup::load(&context, rows.iter().flat_map(attributions)).await?;
    let now = now();
    let response = response(
        StatusCode::OK,
        &rows
            .iter()
            .map(|v| encode_campaign(v, &lookup, now))
            .collect::<Result<Vec<_>, _>>()?,
        None,
    )?;
    // Retain admission until the body is consumed or the client disconnects.
    // Slow readers must not accumulate unlimited already-serialized lists.
    use futures_util::StreamExt;
    let (parts, body) = response.into_parts();
    let stream = body.into_data_stream().map(move |frame| {
        let _keep_alive = &permit;
        frame
    });
    Ok(Response::from_parts(
        parts,
        axum::body::Body::from_stream(stream),
    ))
}
async fn read(context: Context, Path(id): Path<i64>) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let c = context
        .campaigns()
        .get(user.identity, id)
        .await
        .map_err(error)?;
    let lookup = Lookup::load(&context, attributions(&c)).await?;
    response(StatusCode::OK, &encode_campaign(&c, &lookup, now())?, None)
}
async fn context(context: Context, Path(id): Path<i64>) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let campaign = context
        .campaigns()
        .header(user.identity, id)
        .await
        .map_err(error)?;
    let lookup = Lookup::load(&context, [&campaign.attribution]).await?;
    response(StatusCode::OK, &encode_header(&campaign, &lookup), None)
}
async fn summary(context: Context, Path(id): Path<i64>) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let c = context
        .campaigns()
        .get(user.identity, id)
        .await
        .map_err(error)?;
    let lookup = Lookup::load(&context, attributions(&c)).await?;
    response(StatusCode::OK, &encode_summary(&c, &lookup, now()), None)
}
async fn summaries(context: Context) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let rows = context
        .campaigns()
        .list(user.identity)
        .await
        .map_err(error)?;
    let lookup = Lookup::load(&context, rows.iter().map(|v| &v.attribution)).await?;
    let now = now();
    response(
        StatusCode::OK,
        &details::Summaries {
            total: rows.len(),
            campaigns: rows
                .iter()
                .map(|v| encode_summary(v, &lookup, now))
                .collect(),
        },
        None,
    )
}
async fn complete(context: Context, Path(id): Path<i64>) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    context
        .campaigns()
        .complete(user.identity, id, now())
        .await
        .map_err(error)?;
    response(
        StatusCode::OK,
        &ruphish_contracts::common::Envelope::<()> {
            success: true,
            message: "Campaign completed successfully!".into(),
            data: None,
        },
        None,
    )
}

/// Request body for pause/resume (issues #117, #118). `sequence` is optional:
/// a caller with no prior read of the hold (e.g. the first pause) omits it;
/// a caller reconciling after a 409 passes the sequence it last observed so a
/// delayed, stale command is rejected rather than silently reapplied.
#[derive(serde::Deserialize, Default)]
struct SendingCommand {
    sequence: Option<i64>,
}

/// Response body for a pause/resume command. `applied` distinguishes a
/// freshly-applied transition from an idempotent replay of an
/// already-applied one (#117 item 6: "repeated logical commands safe").
#[derive(serde::Serialize)]
struct SendingHoldEnvelope {
    campaign_id: i64,
    state: &'static str,
    sequence: i64,
    applied: bool,
}

fn encode_sending_change(change: app::SendingStateChange) -> SendingHoldEnvelope {
    match change {
        app::SendingStateChange::Applied(hold) => SendingHoldEnvelope {
            campaign_id: hold.campaign_id,
            state: hold.state.as_str(),
            sequence: hold.sequence,
            applied: true,
        },
        app::SendingStateChange::AlreadyApplied(hold) => SendingHoldEnvelope {
            campaign_id: hold.campaign_id,
            state: hold.state.as_str(),
            sequence: hold.sequence,
            applied: false,
        },
    }
}

fn sending_error(value: Error) -> Rejection {
    match value {
        Error::Invalid(message) => {
            failure(StatusCode::BAD_REQUEST, ErrorCode::RequestInvalid, &message)
        }
        // Error::Changed (stale/conflicting command, per SendingHoldOutcome::Stale)
        // is mapped to 409 by the shared error() helper, same as elsewhere in the API.
        other => error(other),
    }
}

/// Decode an optional-body command: pause/resume accept `{}` or no body at
/// all when the caller has no sequence to reconcile against.
fn decode_sending_command(body: &Bytes) -> Result<SendingCommand, Rejection> {
    if body.is_empty() {
        return Ok(SendingCommand::default());
    }
    ruphish_contracts::common::decode_request(body, MAX_REQUEST_BYTES).map_err(|_| {
        failure(
            StatusCode::BAD_REQUEST,
            ErrorCode::RequestInvalid,
            "Invalid pause/resume request",
        )
    })
}

async fn pause(context: Context, Path(id): Path<i64>, body: Bytes) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let input = decode_sending_command(&body)?;
    let change = context
        .campaigns()
        .pause(user.identity, id, input.sequence, now())
        .await
        .map_err(sending_error)?;
    response(StatusCode::OK, &encode_sending_change(change), None)
}

async fn resume(context: Context, Path(id): Path<i64>, body: Bytes) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let input = decode_sending_command(&body)?;
    let change = context
        .campaigns()
        .resume(user.identity, id, input.sequence, now())
        .await
        .map_err(sending_error)?;
    response(StatusCode::OK, &encode_sending_change(change), None)
}

async fn delete(context: Context, Path(id): Path<i64>) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    context
        .campaigns()
        .delete(user.identity, id)
        .await
        .map_err(error)?;
    response(
        StatusCode::OK,
        &ruphish_contracts::common::Envelope::<()> {
            success: true,
            message: "Campaign deleted successfully!".into(),
            data: None,
        },
        None,
    )
}
use ruphish_contracts::campaign::request::OverviewPage as Page;
fn read_policy(p: &app::InteractionPolicy) -> reads::Policy {
    reads::Policy {
        track_opens: p.track_opens,
        redirect_url: p.redirect_url.clone(),
        learning_page_id: p.learning_page_id,
    }
}
fn encode_header(c: &app::CampaignHeader, lookup: &Lookup) -> reads::Header {
    let resource = |r: &app::CampaignResource| reads::Resource {
        id: r.id,
        name: r.name.clone(),
    };
    reads::Header {
        attribution: lookup.resolve(&c.attribution),
        id: c.id,
        name: c.name.clone(),
        reporting_mode: c.reporting,
        status: c.status,
        launch_date: date(&c.launch),
        send_by_date: date(&c.send_by),
        url: c.url.clone(),
        template: resource(&c.template),
        page: resource(&c.page),
        smtp: resource(&c.profile),
        subject: c.subject.clone(),
        profile_sender: c.profile_sender.clone(),
        template_sender: c.template_sender.clone(),
        total: c.total,
        policy: c.policy.as_ref().map(read_policy),
        domain_id: c.domain_id,
        domain_block: c.domain_block.clone(),
    }
}
async fn overview(context: Context, Query(page): Query<Page>) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let rows = context
        .campaigns()
        .overview_filtered(
            user.identity,
            page.after,
            page.limit.unwrap_or(50),
            page.completed,
        )
        .await
        .map_err(error)?;
    let lookup = Lookup::load(&context, rows.items.iter().map(|v| &v.attribution)).await?;
    response(
        StatusCode::OK,
        &reads::Overview {
            items: rows
                .items
                .iter()
                .map(|v| encode_header(v, &lookup))
                .collect(),
            next_after: rows.next_after,
            mailer_enabled: context.mailer_enabled(),
        },
        None,
    )
}
use ruphish_contracts::campaign::request::DeliveryPage;
async fn deliveries(
    context: Context,
    Path(id): Path<i64>,
    query: Result<Query<DeliveryPage>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let invalid = || error(Error::Invalid("Invalid delivery page query".into()));
    let Query(page) = query.map_err(|_| invalid())?;
    let sorting = if let Some(sort) = page.sort {
        if page.after != 0 || page.limit.is_some_and(|limit| !(1..=200).contains(&limit)) {
            return Err(invalid());
        }
        Some(directory::sorted_page(
            sort,
            page.order.unwrap_or_default(),
            format!("delivery:{}:{id}", user.identity.id),
            &page.cursor,
        )?)
    } else {
        if !page.cursor.is_empty() || page.order.is_some() {
            return Err(invalid());
        }
        None
    };
    let view = context
        .campaigns()
        .deliveries_sorted(
            user.identity,
            id,
            page.after,
            page.limit.unwrap_or(50),
            sorting,
        )
        .await
        .map_err(error)?;
    let campaign = &view.campaign;
    let lookup = Lookup::load(&context, [&campaign.attribution]).await?;
    let value = reads::Delivery {
        campaign: encode_header(campaign, &lookup),
        counts: view.counts.into_iter().collect(),
        items: view
            .items
            .iter()
            .map(|r| reads::DeliveryRow {
                id: r.id,
                participant: r.participant.as_ref().map(|p| p.as_str().to_owned()),
                rid: r.rid.clone(),
                email: r.email.clone(),
                attempt_count: r.attempt_count,
                state: r.state,
                due: r.due,
                retries: r.retries,
                generation: r.generation,
                code: r.code.clone(),
                attempts: r.attempts.iter().map(encode_attempt).collect(),
            })
            .collect(),
        next_after: view.next_after,
        next_cursor: view.next_cursor,
        policy: campaign.policy.as_ref().map(read_policy),
        mailer_enabled: context.mailer_enabled(),
    };
    response(StatusCode::OK, &value, None)
}
use ruphish_contracts::campaign::request::HistoryPage;
async fn delivery_attempts(
    context: Context,
    Path((campaign, result)): Path<(i64, i64)>,
    Query(page): Query<HistoryPage>,
) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let history = context
        .campaigns()
        .delivery_attempts(user.identity, campaign, result, page.before)
        .await
        .map_err(error)?;
    response(
        StatusCode::OK,
        &reads::Attempts {
            result_id: history.result_id,
            email: history.email,
            attempts: history.attempts.iter().map(encode_attempt).collect(),
            next_attempt: history.next_attempt,
        },
        None,
    )
}
fn encode_attempt(a: &app::Attempt) -> reads::Attempt {
    reads::Attempt {
        generation: a.generation,
        started: a.started,
        finished: a.finished,
        state: a.state,
        stage: a.stage.clone(),
        smtp_code: a.smtp_code,
        message_id: a.message_id.clone(),
    }
}

use ruphish_contracts::campaign::request::Resolve;
async fn resolve(
    context: Context,
    Path((campaign, result)): Path<(i64, i64)>,
    body: Bytes,
) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let r: Resolve =
        ruphish_contracts::common::decode_request(&body, MAX_REQUEST_BYTES).map_err(|_| {
            failure(
                StatusCode::BAD_REQUEST,
                ErrorCode::DeliveryActionInvalid,
                "Invalid delivery action",
            )
        })?;
    context
        .campaigns()
        .resolve(
            user.identity,
            campaign,
            result,
            r.generation,
            &r.action,
            now(),
        )
        .await
        .map_err(error)?;
    response(
        StatusCode::OK,
        &ruphish_contracts::common::Envelope::<()> {
            success: true,
            message: "Delivery updated".into(),
            data: None,
        },
        None,
    )
}

async fn test(context: Context, body: Bytes) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let request: wire::Test = ruphish_contracts::common::decode_request(&body, MAX_REQUEST_BYTES)
        .map_err(|_| {
        failure(
            StatusCode::BAD_REQUEST,
            ErrorCode::RequestInvalid,
            "Invalid test request",
        )
    })?;
    let input = command(&context, request.campaign)?;
    let recipient = ruphish_application::resources::Recipient {
        email: request.email,
        first_name: "Sample".into(),
        last_name: "Recipient".into(),
        position: "Training".into(),
    };
    let prepared = context
        .campaigns()
        .prepare(user.identity, &input, now())
        .await
        .map_err(launch_error)?;
    context
        .delivery()
        .test_campaign(user.identity, prepared, recipient, input.url)
        .await
        .map_err(error)?;
    response(
        StatusCode::OK,
        &ruphish_contracts::common::Envelope::<()> {
            success: true,
            message: "Accepted by SMTP server".into(),
            data: None,
        },
        None,
    )
}
async fn duplicate(context: Context, Path(id): Path<i64>) -> Result<Response, Rejection> {
    let user = context.api(None).await?;
    let campaign = context
        .campaigns()
        .get(user.identity, id)
        .await
        .map_err(error)?;
    let mut selection = workflow::Selection {
        groups: campaign
            .groups
            .iter()
            .map(|r| workflow::Reference { id: r.id })
            .collect(),
        template: workflow::Reference { id: 0 },
        page: workflow::Reference { id: 0 },
        smtp: workflow::Reference { id: 0 },
    };
    for resource in &campaign.resources {
        let selected = match resource.kind() {
            Kind::Template => &mut selection.template,
            Kind::Page => &mut selection.page,
            Kind::Profile => &mut selection.smtp,
            Kind::Group | Kind::LearningPage => continue,
        };
        selected.id = resource.id;
    }
    response(
        StatusCode::OK,
        &workflow::Duplicate {
            name: format!("{} (copy)", campaign.name),
            url: campaign.url,
            selection,
            policy: campaign.policy.as_ref().map(read_policy),
            reporting_mode: campaign.audience.mode(),
        },
        None,
    )
}

/// Shared header validation and canonical typed-request fingerprinting.
fn creation_key<T: serde::Serialize>(
    context: &Context,
    input: &T,
) -> Result<Option<(String, String)>, Rejection> {
    use sha2::{Digest, Sha256};
    let Some(key) = context.headers.get("idempotency-key") else {
        return Ok(None);
    };
    let invalid = || {
        failure(
            StatusCode::BAD_REQUEST,
            ErrorCode::IdempotencyKeyInvalid,
            "Invalid idempotency key",
        )
    };
    let key = key.to_str().map_err(|_| invalid())?;
    app::idempotency::validate(key).map_err(|_| invalid())?;
    let bytes = serde_json::to_vec(input).map_err(|_| error(Error::Internal))?;
    Ok(Some((key.to_owned(), hex::encode(Sha256::digest(bytes)))))
}
