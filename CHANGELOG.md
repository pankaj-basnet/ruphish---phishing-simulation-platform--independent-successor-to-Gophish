# Changelog

Development previews have short notes on GitHub Releases. This changelog records user-facing changes for final releases.

## Unreleased

### Features

- Enforce bounded JSON object requests (by [@srothgan](https://github.com/srothgan) in #149).
- Add CSV downloads for saved recipient groups (#112) (by [@pankaj-basnet](https://github.com/pankaj-basnet) in #139).
- Record campaign results through campaign reporting participants and derive recipient status from delivery and events; see [Upgrade to 0.2.0](https://ruphish.com/docs/migration/releases/0-2-0/) before upgrading (by [@srothgan](https://github.com/srothgan) in #150).
- Built-in `Viewer` role with read/export access (`view_objects`) and no modify or administration permissions. New and upgraded SQLite, MySQL, and PostgreSQL installations receive the role automatically and idempotently; custom roles and permission mappings are preserved. (#114) (by [@pankaj-basnet](https://github.com/pankaj-basnet) in #151).
- State the reporting mode in campaign, result, and webhook payloads, and address event history and corrections by campaign participant, in preparation for pseudonymous campaigns; API clients must replace the recipient history and event routes, see [Upgrade to 0.2.0](https://ruphish.com/docs/migration/releases/0-2-0/) (#135) (by [@srothgan](https://github.com/srothgan) in #162).
- Export pseudonymous campaigns to CSV and Excel by participant, without names, addresses, positions, or client categories, in preparation for pseudonymous campaigns (#136) (by [@srothgan](https://github.com/srothgan)).
- Add a "Download CSV" action to the saved recipient group page, so any account with read access to groups can download a group's recipients as CSV without needing write access (#113).
  
### Dependencies

- Update vulnerable Rust and JavaScript dependencies (by [@srothgan](https://github.com/srothgan) in #149).

## 0.1.0 - 2026-11-13

Initial release of Ruphish, a self-hosted phishing simulation platform and successor to Gophish.

### Added

- Create personalized phishing emails with reusable recipient groups, email templates, attachments, and landing pages.
- Save campaign drafts, preview and review content before launch, and send immediately or schedule delivery over a chosen time window.
- Send through your own SMTP service, test sending profiles, and inspect delivery attempts with recovery options for uncertain sends.
- Manage campaign domains and verify them before use, with an optional administrator policy requiring verification.
- Show reusable learning pages after form submissions to explain the exercise and help recipients recognize phishing.
- Explore dashboards and campaign and recipient timelines, with optional email-open tracking, click and submission events, password-presence indicators, and browser and device categories. Export results as CSV or Excel (XLSX).
- Process reported phishing emails through multiple IMAP mailboxes and forward campaign events to signed webhooks.
- Work together on shared resources, drafts, campaigns, and results, with account permissions, creator and editor attribution, and protection against conflicting edits.
- Use the interface in English or German, with separate date-format and time-zone preferences.
- Automate resource management, campaigns, and reporting through a documented HTTP API.
- Run as a standalone native executable with the administration interface included, or deploy with Docker Compose. Choose SQLite, MySQL, or PostgreSQL for storage.
- Migrate supported Gophish SQLite and MySQL databases.

The built-in submission collector records interactions and password presence without collecting entered usernames, passwords, one-time codes, or other form values. Learning pages provide educational content without tracking training completion. See [participant data](https://ruphish.com/docs/user-guide/results/participant-data/) for collection details and limits.

Start with the [installation guide](https://ruphish.com/docs/getting-started/install-ruphish/) or [your first campaign](https://ruphish.com/docs/getting-started/run-your-first-campaign/). If you are moving from Gophish, review the [migration guide](https://ruphish.com/docs/migration/): Ruphish has its own interface and API contracts, so existing integrations need review.
