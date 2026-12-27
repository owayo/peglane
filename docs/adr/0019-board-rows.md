# 0019. Render board cards by visible row

**Accepted · 2026-12-27**

[ADR 0021](0021-board-columns.md) supersedes the shared card rows on the board. The inbox still uses one list item per card.

## Context

A single PC or repository can hold thousands of cards. Building every tile on each redraw makes selection and typing depend on the size of that group. The board needs a common scroll position and drop targets even for empty computers.

## Decision

Group the filtered snapshot using card positions. Build a variable-height GPUI list shared across columns. Create tiles for the rows requested by the list, including the area just outside the viewport. Rebuild positions when the snapshot or grouping changes. Keep selection and form values on the screen by card ID.

## Alternatives and consequences

Deferring whole groups still builds the longest column all at once. Separate vertical scroll positions per column break the alignment of group headings. A shared row can leave space under shorter cards. Filtering and grouping still cover all candidates. Revisit the layout if uneven card heights make scanning difficult or grouping becomes the dominant cost.
