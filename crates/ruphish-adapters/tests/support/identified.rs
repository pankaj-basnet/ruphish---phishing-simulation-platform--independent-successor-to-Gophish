//! Test access to campaign audiences: what an identified campaign must present, and the public
//! identifiers that only the delivery view holds in both reporting modes.
#![allow(
    clippy::panic,
    reason = "A pseudonymous audience in an identified fixture must fail the test"
)]
use ruphish_application::{
    auth::Identity,
    campaign::{Audience, Campaign, Event, RecipientResult, Repository},
    reporting::ParticipantReference,
};

pub trait Identified {
    fn results(&self) -> &[RecipientResult];
    fn events(&self) -> &[Event];
}
impl Identified for Campaign {
    fn results(&self) -> &[RecipientResult] {
        match &self.audience {
            Audience::Identified { recipients, .. } => recipients,
            Audience::Pseudonymous { .. } => panic!("an identified campaign"),
        }
    }
    fn events(&self) -> &[Event] {
        match &self.audience {
            Audience::Identified { events, .. } => events,
            Audience::Pseudonymous { .. } => panic!("an identified campaign"),
        }
    }
}

/// The participant reference that an identified campaign's delivery view names for a recipient.
#[allow(dead_code)] // Not every test binary edits events.
pub async fn participant<R: Repository + ?Sized>(
    campaigns: &R,
    actor: Identity,
    campaign: i64,
    recipient: i64,
) -> ParticipantReference {
    let page = campaigns
        .deliveries(actor, campaign, recipient - 1, 1)
        .await
        .unwrap();
    assert_eq!(page.items[0].id, recipient);
    page.items[0].participant.clone().unwrap()
}
