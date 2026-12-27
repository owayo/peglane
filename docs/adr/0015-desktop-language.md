# 0013. Resolve the display language on each desktop

**Accepted · 2026-12-27**

## Context

The daemon used the `LANG` environment variable to choose Japanese or English when it created settings. Login services can start without that variable. The resulting choice was saved in the same field as a manual selection, so an upgrade cannot tell which users chose their language explicitly.

## Decision

Keep every saved `ja` or `en` choice. Default a missing `language` to `auto` and store that choice in the local settings. The desktop reads the OS language list at startup and when the user selects Auto again. The first Japanese or English entry wins. If neither is available, use English.

Use the resolved language for the window, tray and notifications. Keep the choice out of shared card data and leave the environment of launched agents alone.

## Alternatives and consequences

Saving the detected language would lose the user's intent to follow the OS. Checking the OS on every board update would add work unrelated to card changes. Users who change OS preferences can reselect Auto or restart the desktop.

Older daemons only accept `ja` and `en`. Before reverting to one of those versions, select and save a fixed language. Revisit the lookup policy if Peglane adds more languages or needs to respond immediately to OS language changes.
