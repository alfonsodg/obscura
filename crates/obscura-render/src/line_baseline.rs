//! Baseline alignment and `vertical-align` for inline lines (CSS 2.2
//! section 10.8.1), layered on the flex-row line model in `dom`.
//!
//! The default line model top-aligns its participants and gives short atoms
//! the parent's strut through margins. That is exact for lines whose
//! participants share one font and fit inside the strut, but it cannot place
//! a box against a baseline it does not own: a short image beside a tall one,
//! text beside a tall image, or any box shifted by `vertical-align`. Only
//! those lines switch to taffy's baseline alignment here; every other line
//! keeps the default model untouched.
//!
//! On a switched line every participant reports the same reference point to
//! taffy: the line baseline moved down by the parent strut's descent. A text
//! leaf reports its bottom edge, which is exactly that point for text in the
//! parent's font and line-height. An atom whose CSS baseline is its bottom
//! margin edge reserves the strut descent as bottom margin. A box whose
//! baseline is elsewhere, or that `vertical-align` shifts, is wrapped with a
//! zero-width carrier leaf whose height places that reference point.

use std::collections::HashMap;

use obscura_dom::tree::{DomTree, NodeId};
use taffy::TaffyTree;

use crate::inline::TextEngine;
use crate::{Dimension, LayoutStyle, VerticalAlign};

/// The x-height fraction of the em for the bundled faces (Liberation
/// Sans/Serif/Mono carry `sxHeight` 1082/2048), matching the `ex` unit.
const X_HEIGHT_EM: f32 = 0.528_320_3;

/// Chromium resolves `sub` to `font-size / 5 + 1` and `super` to
/// `font-size / 3 + 1` of the parent box, in 1/64 px layout units.
fn layout_unit(value: f32) -> f32 {
    (value * 64.0).floor() / 64.0
}

/// The shift of a `sub`/`super` box folded into a shaped run: only when its
/// own strut stays inside the parent's, so the line box does not grow and the
/// shift is a pure paint offset. Bundled metrics keep the decision available
/// while the run is built.
pub(crate) fn folded_shift(own: &LayoutStyle, parent: &LayoutStyle) -> Option<f32> {
    let parent_size = parent.font_size.unwrap_or(16.0);
    let shift = match own.vertical_align? {
        VerticalAlign::Sub => -layout_unit(parent_size / 5.0 + 1.0),
        VerticalAlign::Super => layout_unit(parent_size / 3.0 + 1.0),
        _ => return None,
    };
    let (parent_ascent, parent_line) = crate::inline::bundled_strut(parent);
    let (ascent, line) = crate::inline::bundled_strut(own);
    let fits = ascent + shift <= parent_ascent + 0.01
        && (line - ascent) - shift <= (parent_line - parent_ascent) + 0.01;
    fits.then_some(shift)
}

/// One inline line being built: the parent box that owns the line and the
/// lookups needed to classify its participants.
pub(crate) struct Line<'a> {
    pub tree: &'a DomTree,
    pub parent: &'a LayoutStyle,
    pub styles: &'a HashMap<NodeId, LayoutStyle>,
    pub id_map: &'a HashMap<taffy::NodeId, NodeId>,
    pub words: &'a HashMap<taffy::NodeId, (NodeId, String)>,
    /// Pure-text containers measured as one shaped leaf.
    pub whole: &'a HashMap<NodeId, usize>,
    pub engine: &'a TextEngine,
    /// The line holds text, so it keeps the strut even in quirks mode.
    pub has_text: bool,
}

/// How a participant exposes its baseline.
enum Participant {
    /// Text leaf, BR, placeholder, or text control: taffy's own baseline is
    /// already the shared reference point.
    Natural,
    /// Replaced element or empty inline-block: CSS baseline is the bottom
    /// margin edge. `height` is the margin-box height when it is known.
    BottomEdge { height: Option<f32> },
    /// Text box: CSS baseline is the first line's baseline, `baseline` below
    /// the margin-box top, with the box's own strut descent below it.
    /// `height` is the margin-box height of a single line.
    Text {
        baseline: f32,
        descent: f32,
        height: f32,
    },
}

fn margin_length(value: taffy::style::LengthPercentageAuto) -> Option<f32> {
    value
        .resolve_to_option(f32::NAN, |_, _| f32::NAN)
        .filter(|value| value.is_finite())
}

fn is_text_control(tree: &DomTree, id: NodeId) -> bool {
    tree.borrow_node(id).is_some_and(|node| {
        node.as_element()
            .is_some_and(|element| match element.local.as_ref() {
                "select" => true,
                "input" => !node.get_attribute("type").is_some_and(|kind| {
                    let kind = kind.trim();
                    kind.eq_ignore_ascii_case("checkbox")
                        || kind.eq_ignore_ascii_case("radio")
                        || kind.eq_ignore_ascii_case("image")
                }),
                _ => false,
            })
    })
}

/// Form controls: the default line model aligns these against text itself.
fn is_form_control(tree: &DomTree, id: NodeId) -> bool {
    tree.borrow_node(id).is_some_and(|node| {
        node.as_element().is_some_and(|element| {
            matches!(
                element.local.as_ref(),
                "input" | "select" | "textarea" | "button"
            )
        })
    })
}

fn is_out_of_flow(style: &LayoutStyle) -> bool {
    matches!(style.position, Some(taffy::Position::Absolute)) || style.float.is_some()
}

impl Line<'_> {
    fn strut(&self, style: &LayoutStyle) -> (f32, f32) {
        crate::dom::inline_strut(style, self.engine)
    }

    fn classify(
        &self,
        taffy_tree: &TaffyTree<usize>,
        node: taffy::NodeId,
        id: NodeId,
        style: &LayoutStyle,
    ) -> Participant {
        let Ok(current) = taffy_tree.style(node) else {
            return Participant::Natural;
        };
        let margin_top = margin_length(current.margin.top);
        let margin_bottom = margin_length(current.margin.bottom);
        let vertical_edges =
            style.padding.top + style.padding.bottom + style.border.top + style.border.bottom;
        if self.whole.contains_key(&id)
            || (style.display == crate::Display::Inline
                && !style.is_inline_block
                && !style.is_replaced_box
                && taffy::TraversePartialTree::child_count(taffy_tree, node) > 0)
        {
            let (Some(top), Some(bottom)) = (margin_top, margin_bottom) else {
                return Participant::Natural;
            };
            if style.padding_percent[0].is_some() || style.padding_percent[2].is_some() {
                return Participant::Natural;
            }
            let (ascent, line_height) = self.strut(style);
            return Participant::Text {
                baseline: top + style.padding.top + style.border.top + ascent,
                descent: (line_height - ascent).max(0.0),
                height: top + vertical_edges + line_height + bottom,
            };
        }
        let leaf = taffy::TraversePartialTree::child_count(taffy_tree, node) == 0;
        if !leaf
            || !(style.is_replaced_box || style.is_inline_block)
            || is_text_control(self.tree, id)
        {
            return Participant::Natural;
        }
        let height = current.size.height.into_option().and_then(|height| {
            let border_box = match style.box_sizing {
                crate::BoxSizing::BorderBox => height.max(vertical_edges),
                _ => height + vertical_edges,
            };
            let top = margin_top?;
            let bottom = margin_bottom?;
            (style.padding_percent[0].is_none() && style.padding_percent[2].is_none())
                .then_some(top + border_box + bottom)
        });
        Participant::BottomEdge { height }
    }

    /// Baseline-relative shift (positive raises) of a box whose CSS baseline
    /// sits `baseline` below its margin-box top in a box `height` tall.
    fn shift(
        &self,
        align: VerticalAlign,
        own: &LayoutStyle,
        baseline: Option<f32>,
        height: Option<f32>,
    ) -> Option<f32> {
        let parent_size = self.parent.font_size.unwrap_or(16.0);
        match align {
            VerticalAlign::Baseline | VerticalAlign::Top | VerticalAlign::Bottom => None,
            VerticalAlign::Sub => Some(-layout_unit(parent_size / 5.0 + 1.0)),
            VerticalAlign::Super => Some(layout_unit(parent_size / 3.0 + 1.0)),
            VerticalAlign::Middle => {
                Some(parent_size * X_HEIGHT_EM / 2.0 + height? / 2.0 - baseline?)
            }
            VerticalAlign::TextTop => {
                let (ascent, _) = self.engine.inline_font_box_metrics(self.parent);
                Some(ascent - baseline?)
            }
            VerticalAlign::TextBottom => {
                let (_, descent) = self.engine.inline_font_box_metrics(self.parent);
                Some(height? - baseline? - descent)
            }
            VerticalAlign::Length(length) => {
                let size = own.font_size.unwrap_or(16.0);
                match length {
                    Dimension::Px(px) => Some(px),
                    Dimension::Percent(fraction) => {
                        Some(fraction * self.engine.selected_line_height(own))
                    }
                    Dimension::Em(value) => Some(value * size),
                    Dimension::Ex(value) => Some(value * size * X_HEIGHT_EM),
                    _ => None,
                }
            }
        }
    }

    /// Whether the default line model cannot place this line: a participant
    /// is shifted, or a bottom-edge atom taller than the strut ascent shares
    /// the line with another participant, or is a lone inline-block that
    /// still needs the strut descent below it.
    fn needs_baselines(&self, taffy_tree: &TaffyTree<usize>, atoms: &[taffy::NodeId]) -> bool {
        let mut participants = 0usize;
        let mut tallest: Option<(f32, bool)> = None;
        for &atom in atoms {
            if let Some((_, word)) = self.words.get(&atom) {
                participants += usize::from(!word.trim().is_empty());
                continue;
            }
            let Some((&id, style)) = self
                .id_map
                .get(&atom)
                .and_then(|id| self.styles.get(id).map(|style| (id, style)))
            else {
                continue;
            };
            if is_out_of_flow(style) {
                continue;
            }
            participants += 1;
            match style.vertical_align {
                Some(align) if align.requires_shift() => return true,
                Some(VerticalAlign::Top | VerticalAlign::Bottom) => {}
                _ if !(style.is_replaced_box || style.is_inline_block)
                    || is_form_control(self.tree, id) => {}
                _ => {
                    if let Participant::BottomEdge {
                        height: Some(height),
                    } = self.classify(taffy_tree, atom, id, style)
                    {
                        // A lone replaced element keeps the default model,
                        // which reserves its strut descent.
                        let lone_ok = !style.is_replaced_box;
                        if tallest.is_none_or(|(tallest, _)| height > tallest) {
                            tallest = Some((height, lone_ok));
                        }
                    }
                }
            }
        }
        let Some((tallest, lone_ok)) = tallest else {
            return false;
        };
        let (ascent, _) = self.strut(self.parent);
        tallest > ascent && (participants > 1 || (lone_ok && self.reserves_strut()))
    }

    fn reserves_strut(&self) -> bool {
        self.has_text || !self.tree.is_quirks()
    }
}

fn set_align_self(taffy_tree: &mut TaffyTree<usize>, node: taffy::NodeId, align: taffy::AlignSelf) {
    if let Ok(current) = taffy_tree.style(node) {
        let mut adjusted = current.clone();
        adjusted.align_self = Some(align);
        let _ = taffy_tree.set_style(node, adjusted);
    }
}

/// Wrap `node` so the wrapper's baseline sits `carrier` below its top.
fn carry(taffy_tree: &mut TaffyTree<usize>, node: taffy::NodeId, carrier: f32) -> taffy::NodeId {
    let Ok(current) = taffy_tree.style(node).cloned() else {
        return node;
    };
    let Ok(leaf) = taffy_tree.new_leaf(taffy::Style {
        size: taffy::Size {
            width: taffy::Dimension::length(0.0),
            height: taffy::Dimension::length(carrier.max(0.0)),
        },
        flex_shrink: 0.0,
        ..Default::default()
    }) else {
        return node;
    };
    let mut inner = current.clone();
    inner.align_self = None;
    let _ = taffy_tree.set_style(node, inner);
    let wrapper = taffy::Style {
        display: taffy::Display::Flex,
        flex_direction: taffy::FlexDirection::Row,
        flex_wrap: taffy::FlexWrap::NoWrap,
        align_items: Some(taffy::AlignItems::FLEX_START),
        align_self: Some(taffy::AlignSelf::BASELINE),
        flex_grow: 0.0,
        flex_shrink: current.flex_shrink,
        ..Default::default()
    };
    taffy_tree
        .new_with_children(wrapper, &[leaf, node])
        .unwrap_or(node)
}

/// Switch the line held by `atoms` to baseline alignment when the default
/// model cannot place it. Returns `true` when the caller must give the line
/// container `align-items: baseline`; `atoms` then holds the strut leaf and
/// any carrier wrappers in place of the shifted boxes.
pub(crate) fn align_line(
    line: &Line,
    taffy_tree: &mut TaffyTree<usize>,
    atoms: &mut Vec<taffy::NodeId>,
) -> bool {
    if line.parent.vertical_writing == Some(true) || !line.needs_baselines(taffy_tree, atoms) {
        return false;
    }
    let (ascent, line_height) = line.strut(line.parent);
    let reserve = line.reserves_strut();
    let descent = if reserve {
        (line_height - ascent).max(0.0)
    } else {
        0.0
    };
    let mut placed = Vec::with_capacity(atoms.len() + 1);
    if reserve {
        // The strut: a zero-width participant one line-height tall whose
        // bottom is the shared reference point. It also keeps taffy's
        // baseline pass active on a line with a single other participant.
        if let Ok(strut) = taffy_tree.new_leaf(taffy::Style {
            size: taffy::Size {
                width: taffy::Dimension::length(0.0),
                height: taffy::Dimension::length(line_height.max(0.0)),
            },
            flex_shrink: 0.0,
            ..Default::default()
        }) {
            placed.push(strut);
        }
    }
    for &atom in atoms.iter() {
        placed.push(place(line, taffy_tree, atom, descent));
    }
    *atoms = placed;
    true
}

fn place(
    line: &Line,
    taffy_tree: &mut TaffyTree<usize>,
    node: taffy::NodeId,
    descent: f32,
) -> taffy::NodeId {
    if line.words.contains_key(&node) {
        return node;
    }
    let Some((&id, style)) = line
        .id_map
        .get(&node)
        .and_then(|id| line.styles.get(id).map(|style| (id, style)))
    else {
        // Static-position placeholders and forced-break leaves stay at the
        // line top, as in the default model.
        set_align_self(taffy_tree, node, taffy::AlignSelf::FLEX_START);
        return node;
    };
    if is_out_of_flow(style) {
        return node;
    }
    match style.vertical_align {
        Some(VerticalAlign::Top) => {
            set_align_self(taffy_tree, node, taffy::AlignSelf::FLEX_START);
            return node;
        }
        Some(VerticalAlign::Bottom) => {
            set_align_self(taffy_tree, node, taffy::AlignSelf::FLEX_END);
            return node;
        }
        _ => {}
    }
    let align = style.vertical_align.unwrap_or(VerticalAlign::Baseline);
    // A carrier would become the containing block of a percentage width.
    let can_carry =
        !matches!(style.width, Dimension::Percent(_)) && style.size_expressions[0].is_none();
    match line.classify(taffy_tree, node, id, style) {
        Participant::Natural => node,
        Participant::BottomEdge {
            height: Some(height),
        } if can_carry => {
            let shift = line
                .shift(align, style, Some(height), Some(height))
                .unwrap_or(0.0);
            carry(taffy_tree, node, height + descent + shift)
        }
        Participant::BottomEdge { .. } if !can_carry => node,
        Participant::BottomEdge { .. } => {
            // Taffy reports a leaf's baseline at its border-box bottom, so a
            // box of unknown height reaches the shared reference point
            // through a block wrapper, whose baseline is its own bottom edge.
            if descent <= 0.0 {
                return node;
            }
            let Ok(current) = taffy_tree.style(node).cloned() else {
                return node;
            };
            let mut inner = current.clone();
            inner.align_self = None;
            let _ = taffy_tree.set_style(node, inner);
            let wrapper = taffy::Style {
                display: taffy::Display::Block,
                padding: taffy::Rect {
                    left: taffy::style::LengthPercentage::length(0.0),
                    right: taffy::style::LengthPercentage::length(0.0),
                    top: taffy::style::LengthPercentage::length(0.0),
                    bottom: taffy::style::LengthPercentage::length(descent),
                },
                align_self: Some(taffy::AlignSelf::BASELINE),
                flex_grow: 0.0,
                flex_shrink: current.flex_shrink,
                ..Default::default()
            };
            taffy_tree
                .new_with_children(wrapper, &[node])
                .unwrap_or(node)
        }
        Participant::Text {
            baseline,
            descent: own_descent,
            height,
        } => {
            let shift = line
                .shift(align, style, Some(baseline), Some(height))
                .unwrap_or(0.0);
            let whole = line.whole.contains_key(&id);
            if !can_carry || (shift == 0.0 && !whole && own_descent == descent) {
                return node;
            }
            carry(taffy_tree, node, baseline + descent + shift)
        }
    }
}
