---
name: eviq-design
description: Design, implement, or review a polished web or desktop interface, including typography, layout, visual hierarchy, accessibility, motion, and screenshot review.
---

# Eviq Design

## Establish the design direction

- Identify the primary user, their next decision, and the shortest path to completing it. Sketch
  the information hierarchy before choosing decoration. Keep one primary action per decision.
- Inspect the product's tokens, components, and neighboring screens. Extend them before adding
  another pattern. For a new surface, choose a visual direction tied to the product's purpose
  and state which elements carry it: type, geometry, color, or imagery.
- Design the dense state as well as the ideal one: long labels, sparse data, loading, empty,
  disabled, error, success, and destructive confirmation. Errors need a concrete recovery path.

## Build the visual system

| Concern | Practical checks |
|---|---|
| Typography | Use named display, heading, body, and metadata styles; distinguish roles with size, weight, and line height, not color alone. Set a readable measure for prose and use tabular numerals where numbers align. Test fallback fonts and long text. |
| Spacing | Derive gaps, insets, and gutters from a short scale. Put related items closer than unrelated items, align optical edges, and leave breathing room around the primary action. |
| Layout | Choose a grid from the content, not a preset breakpoint. Protect minimum readable panel widths, allow wrapping, and collapse or reorder secondary panes before shrinking essentials. Check narrow and wide windows, zoom, and overflow. |
| Color | Name tokens for roles (surface, text, border, accent, danger, focus). Reserve the strongest contrast for actions and essential status. Verify WCAG AA contrast: 4.5:1 for normal text, 3:1 for large text and relevant UI boundaries. |
| Elevation | Use a small stack of surface, raised, and overlay levels. Pair a subtle border or tonal change with a restrained shadow; don't add shadow to every container. Check overlays against both dense and sparse backgrounds. |
| Motion | Animate only changes that convey location, relationship, or feedback. Use shared durations and easing, prefer opacity and transforms, keep controls usable while moving, and provide equivalent feedback under reduced motion. |
| Interaction | Specify resting, hover, pressed, focus-visible, disabled, and pending states. Keep keyboard order logical, accessible names meaningful, dismissal predictable, and touch targets comfortably sized. Never rely on hue, pointer hover, or animation alone. |

## Screenshot self-review

1. Render representative real content in the actual target surface. Capture the most important
   viewport and the tightest supported one, plus an interaction or edge state. Use existing
   automated screenshots or Computer Use where available; don't capture secrets or private data.
2. Inspect the images at normal size: what reads first, what looks clickable, what wraps or clips,
   what breaks alignment, and where is the spacing or contrast inconsistent? Compare with the
   nearby screens and with the intended visual direction.
3. Fix the largest observed mismatch, then capture the changed state again. Check keyboard
   navigation and focus separately; a screenshot cannot verify them. Report image paths, viewport
   sizes, and anything you could not render or exercise.
