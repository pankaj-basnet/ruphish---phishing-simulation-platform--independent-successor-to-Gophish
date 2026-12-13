---
title: Release upgrades
description: Review what each Ruphish release changes for an existing installation and its API clients before you upgrade.
sidebar:
  order: 950
prev: {"label": "Migration overview", "link": "/docs/migration/"}
---

Every release upgrades the same way: back up, replace the application, and let startup apply its database changes. [Upgrade Ruphish](../../administration/hosting-and-maintenance/upgrade-ruphish.md) describes that procedure. A release page explains what that release changes for an installation that already runs Ruphish: its database changes, the API clients and workflows it affects, what to do before and after upgrading, and what to verify.

Read the page of every release after your current version, oldest first, before you upgrade. Releases without a page need no action beyond the procedure.

| Release | Upgrades from | State |
| --- | --- | --- |
| [0.2.0](0-2-0.md) | 0.1.0 | In development. The page lists the changes merged so far. |

Coming from Gophish instead? Follow [Migration from Gophish](../from-gophish/index.md). A converted Gophish database starts at the current release, so its release pages do not apply.
