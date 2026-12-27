# 0021. Stack cards independently in each board column

**Accepted · 2026-12-28**

## Context

[ADR 0019](0019-board-rows.md) aligned cards across columns to share a virtual list. In [issue #90](https://github.com/owayo/peglane/issues/90), a holder line in one column increased the gap between cards in the next column from 10 to 39 pixels. A single group can contain thousands of cards. PC drop targets and group headings must still scroll together.

## Decision

Use one GPUI list item per board group. Within it, each column uses cumulative card heights to find the visible cards and a small margin above and below them. GPUI lays out those cards with a 10-pixel gap. Padding represents the cards outside that range. The tallest column sets the next group's position. The single-column inbox keeps its existing list.

## Alternatives and consequences

Separate scroll areas would let group headings drift apart. Rendering every card in a visible group would bring back the cost of building long columns on each redraw.

The board keeps measured heights by card ID and estimates heights for unseen cards. As cards come into view or titles wrap at a new width, the measurements can change the remaining scroll distance. Revisit the estimates and the cost of updating offsets if large groups show scroll jumps or slow frames.
