//! Independent populated release observation data and expected read results.
pub const HISTORY: &str = r#"
INSERT INTO campaigns(id,user_id,name,status) VALUES(7,1,'Historical observations','Completed');
INSERT INTO results(id,campaign_id,user_id,email) VALUES(11,7,1,'alice@example.test'),(12,7,1,'bob@example.test'),(13,7,1,'bob@example.test');
INSERT INTO pages(id,user_id,name,html,redirect_url) VALUES(8,1,'Historical page','<form><input type="password" name="password"></form>','');
INSERT INTO ruphish_campaign_policy(campaign_id,redirect_url) VALUES(7,'');
"#;

/// Observations of the historical audience, inserted once it has participants.
pub const OBSERVATIONS: &str = r#"
INSERT INTO events(id,campaign_id,time,kind,metadata,participant_id,source) VALUES(40,7,'2026-10-23T00:00:00Z','form_submitted','{"password_present":true}',(SELECT participant_id FROM ruphish_participant_recipients WHERE result_id=11),'public'),(41,7,'2026-10-23T00:00:01Z','email_opened','',NULL,'legacy'),(42,7,'2026-10-23T00:00:02Z','link_clicked','',NULL,'legacy');
INSERT INTO ruphish_legacy_event_attributions(event_id,email) VALUES(41,'missing@example.test'),(42,'bob@example.test');
INSERT INTO ruphish_participant_receipts(participant_id,request_id) SELECT participant_id,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' FROM ruphish_participant_recipients WHERE result_id=11;
"#;

pub const READ_HISTORY: &str = "SELECT e.id,e.kind,l.result_id,e.source,e.metadata FROM events e LEFT JOIN ruphish_participant_recipients l ON l.participant_id=e.participant_id ORDER BY e.id";
pub type Observation = (i64, String, Option<i64>, String, String);
pub fn verify_history(rows: Vec<Observation>) {
    assert_eq!(
        rows,
        vec![
            (
                40,
                "form_submitted".into(),
                Some(11),
                "public".into(),
                "{\"password_present\":true}".into()
            ),
            (41, "email_opened".into(), None, "legacy".into(), "".into()),
            (42, "link_clicked".into(), None, "legacy".into(), "".into()),
        ]
    );
}
