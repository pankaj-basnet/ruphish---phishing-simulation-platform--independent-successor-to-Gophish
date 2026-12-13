//! Raw seeds insert launched audience rows directly. Run the provider's statement after
//! inserting them to leave the state launch would: each audience row without a reporting
//! participant receives one, and each without a delivery receives an accepted one at Go zero
//! time. Seeds that need another delivery insert it first. Recipient events are inserted
//! afterwards with the participant, `(SELECT participant_id FROM ruphish_participant_recipients
//! WHERE result_id=…)`. Rows already handled are left unchanged, so the statement can follow
//! every seed step.
macro_rules! attribute {
    ($reference:literal) => {
        concat!(
            "INSERT INTO ruphish_participants(campaign_id,reference) SELECT r.campaign_id,",
            $reference,
            " FROM results r WHERE r.campaign_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM ruphish_participant_recipients l WHERE l.result_id=r.id);
INSERT INTO ruphish_participant_recipients(participant_id,result_id) SELECT p.id,r.id FROM results r JOIN ruphish_participants p ON p.campaign_id=r.campaign_id AND p.reference=",
            $reference,
            " WHERE NOT EXISTS(SELECT 1 FROM ruphish_participant_recipients l WHERE l.result_id=r.id);
INSERT INTO ruphish_delivery(result_id,campaign_id,state,due) SELECT r.id,r.campaign_id,'accepted',-62135596800 FROM results r WHERE r.campaign_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM ruphish_delivery d WHERE d.result_id=r.id);"
        )
    };
}

pub const SQLITE: &str = attribute!("printf('%032x',r.id)");
#[allow(dead_code)] // Not every test binary seeds a server provider.
pub const MYSQL: &str = attribute!("LOWER(LPAD(HEX(r.id),32,'0'))");
#[allow(dead_code)] // Not every test binary seeds a server provider.
pub const POSTGRES: &str = attribute!("lpad(to_hex(r.id),32,'0')");
