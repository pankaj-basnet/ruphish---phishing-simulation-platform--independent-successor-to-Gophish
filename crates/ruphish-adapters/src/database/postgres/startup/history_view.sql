 SELECT e.id,
    e.campaign_id,
    COALESCE(r.email, a.email, ''::character varying) AS email,
    e."time",
    (
        CASE e.kind
            WHEN 'campaign_created'::text THEN 'Campaign Created'::character varying
            WHEN 'email_sent'::text THEN 'Email Sent'::character varying
            WHEN 'email_error'::text THEN 'Error Sending Email'::character varying
            WHEN 'email_opened'::text THEN 'Email Opened'::character varying
            WHEN 'link_clicked'::text THEN 'Clicked Link'::character varying
            WHEN 'form_submitted'::text THEN 'Submitted Data'::character varying
            WHEN 'email_reported'::text THEN 'Email Reported'::character varying
            WHEN 'delivery_reconciled'::text THEN 'Delivery reconciled'::character varying
            ELSE e.kind
        END)::text AS message,
    e.metadata AS details,
    l.result_id AS recipient_id,
    e.participant_id,
    e.source,
    e.edited,
    e.revision,
    e.client
   FROM (((events e
     LEFT JOIN ruphish_participant_recipients l ON ((l.participant_id = e.participant_id)))
     LEFT JOIN results r ON ((r.id = l.result_id)))
     LEFT JOIN ruphish_legacy_event_attributions a ON ((a.event_id = e.id)));
