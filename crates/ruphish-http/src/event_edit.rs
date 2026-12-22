//! Participant event history and corrections, using the existing authentication and CSRF boundary.
use crate::{
    auth::{AuthState, Context, Rejection, failure},
    resources::{error, response},
};
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query},
    http::StatusCode,
    response::Response,
    routing::get,
};
use ruphish_application::{
    datetime, event_edit::Change, reporting::ParticipantReference, resources::Error,
};
use ruphish_contracts::{
    campaign::{reads, request::HistoryPage},
    errors::ErrorCode,
};

const MAX_REQUEST_BYTES: usize = 4096;

pub(crate) fn routes() -> Router<AuthState> {
    Router::new()
        .route(
            "/api/campaigns/{campaign}/participants/{participant}/events",
            get(history).post(change),
        )
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}
/// Text that is not a canonical reference names no participant of any campaign.
fn reference(value: &str) -> Result<ParticipantReference, Rejection> {
    ParticipantReference::parse(value).ok_or_else(|| error(Error::NotFound("Participant")))
}
async fn history(
    c: Context,
    Path((campaign, participant)): Path<(i64, String)>,
    Query(page): Query<HistoryPage>,
) -> Result<Response, Rejection> {
    let user = c.api(None).await?;
    let participant = reference(&participant)?;
    let history = c
        .campaigns()
        .participant_events(user.identity, campaign, &participant, page.before)
        .await
        .map_err(error)?;
    let events = history
        .events
        .into_iter()
        .map(|event| {
            let time = &event.record.current.time;
            reads::HistoryEvent {
                id: event.record.id,
                time: crate::response::stored_date(time),
                at: datetime::parse_stored(time)
                    .ok()
                    .filter(|t| *t != datetime::ZERO_TIMESTAMP)
                    .map(|t| t.as_second()),
                message: event.record.current.kind.label().to_owned(),
                details: event.details,
                record: event.record,
            }
        })
        .collect();
    response(
        StatusCode::OK,
        &reads::ParticipantHistory {
            participant: participant.as_str().to_owned(),
            events,
            next_event: history.next_event,
        },
        None,
    )
}
async fn change(
    c: Context,
    Path((campaign, participant)): Path<(i64, String)>,
    body: Bytes,
) -> Result<Response, Rejection> {
    let user = c.api(None).await?;
    user.require("modify_objects")
        .map_err(|e| error(e.into()))?;
    let participant = reference(&participant)?;
    let request: Change = ruphish_contracts::common::decode_request(&body, MAX_REQUEST_BYTES)
        .map_err(|_| {
            failure(
                StatusCode::BAD_REQUEST,
                ErrorCode::RequestInvalid,
                "Invalid event change structure",
            )
        })?;
    let result = c
        .campaigns()
        .change_event(
            user.identity,
            campaign,
            &participant,
            request,
            datetime::now().as_second(),
        )
        .await
        .map_err(error)?;
    response(StatusCode::OK, &result, None)
}
