//! `vertical-align` baseline shifts (CSS 2.2 section 10.8.1).
//!
//! Layout follows the upstream flex-row line model: `top`, `middle` and
//! `bottom` are cross-axis alignments, and the baseline shifts (`sub`,
//! `super`, lengths and percentages) move the box by a relative offset
//! against its unshifted position. The fixtures compare each shifted box with
//! an identical unshifted twin, so they measure the shift alone.
//!
//! The fixtures use Liberation Mono (`monospace`) at `20px/23px`. Taffy
//! rounds final geometry to whole pixels, halves up.

#![cfg(feature = "paint")]

use obscura_dom::tree_sink::parse_html;
use obscura_render::layout_dom;
use obscura_render::style::supports_declaration;
use obscura_render::VerticalAlign;

const LINE_HEIGHT: f32 = 23.0;

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < 0.01,
        "{what}: expected {expected}, got {actual}"
    );
}

/// The shift of `#item` in each row against `#base` in the plain row, in CSS
/// pixels; positive values move the box up.
fn raise_of(html: &str, ids: &[&str]) -> Vec<f32> {
    let tree = parse_html(html);
    let laid = layout_dom(&tree, (800.0, 600.0));
    let y = |id: &str| {
        let rect = laid.rects[&tree.get_element_by_id(id).unwrap()];
        let row = laid.rects[&tree.get_element_by_id(&format!("row-{id}")).unwrap()];
        rect.y - row.y
    };
    let base = y("base");
    ids.iter().map(|id| base - y(id)).collect()
}

/// Lengths shift by their own value, percentages by the element's used
/// line-height, and font-relative units by its font-size.
#[test]
fn vertical_align_lengths_and_percentages_shift_replaced_boxes() {
    let html = r#"<style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
            img{width:10px;height:10px}
            #px{vertical-align:10px}
            #negative{vertical-align:-10px}
            #percent{vertical-align:50%}
            #em{vertical-align:0.5em}
        </style>
        <div class="line" id="row-base"><img id="base"></div>
        <div class="line" id="row-px"><img id="px"></div>
        <div class="line" id="row-negative"><img id="negative"></div>
        <div class="line" id="row-percent"><img id="percent"></div>
        <div class="line" id="row-em"><img id="em"></div>"#;
    let raised = raise_of(html, &["px", "negative", "percent", "em"]);
    assert_close(raised[0], 10.0, "10px raise");
    assert_close(raised[1], -10.0, "-10px lower");
    // 50% of the 23px line-height is 11.5px; pixel rounding reports 11 or 12.
    assert!((raised[2] - 11.5).abs() <= 0.5, "50% of line-height: {}", raised[2]);
    assert_close(raised[3], 10.0, "0.5em raise");
}

/// `super` raises inline text by 0.375em of the parent font and `sub` lowers
/// it by 0.25em, both relative to the unshifted neighbor word.
#[test]
fn super_and_sub_shift_text_against_neighbor_words() {
    for (align, expected) in [("super", 7.5), ("sub", -5.0)] {
        let tree = parse_html(&format!(
            r#"<style>
                html,body{{margin:0}}
                .line{{font:20px/23px monospace}}
            </style>
            <div class="line" id="row">x<span id="shifted" style="vertical-align:{align}">y</span></div>"#
        ));
        let laid = layout_dom(&tree, (800.0, 300.0));
        let row = tree.get_element_by_id("row").unwrap();
        let span = tree.get_element_by_id("shifted").unwrap();
        let word_y = |node| laid.text_runs.get(&node).expect("per-word text runs")[0].0.y;
        let plain = word_y(tree.children(row)[0]);
        let moved = word_y(tree.children(span)[0]);
        assert!(
            (plain - moved - expected).abs() <= 0.5,
            "{align}: expected a {expected}px raise, got {}",
            plain - moved
        );
    }
}

/// Stylesheets are the authored path on real pages, so a cascade rule must
/// drive the same shift as an inline style.
#[test]
fn stylesheet_rule_shifts_span_words_like_inline_style() {
    let tree = parse_html(
        r#"<style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
            #raised span{vertical-align:super}
        </style>
        <div class="line" id="raised">x<span>y</span></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let raised_div = tree.get_element_by_id("raised").unwrap();
    let span = tree.children(raised_div)[1];
    let word_y = |node| laid.text_runs.get(&node).expect("per-word text runs")[0].0.y;
    let shift = word_y(tree.children(raised_div)[0]) - word_y(tree.children(span)[0]);
    assert!((shift - 7.5).abs() <= 0.5, "a cascade rule must shift the span: {shift}");
}

/// Pure text mixed with an atomic inline keeps exact line geometry: the
/// per-word baseline participation must not change wrapped line heights.
#[test]
fn wrapped_text_lines_keep_their_line_heights() {
    let tree = parse_html(
        r#"<style>
            html,body{margin:0}
            #two-lines{font:20px/23px monospace;width:40px}
            #anchor{display:inline-block;width:0;height:0}
        </style>
        <div id="two-lines">aa bb<span id="anchor"></span></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let rect = laid.rects[&tree.get_element_by_id("two-lines").unwrap()];
    // Liberation Mono advances 12.002px per glyph at 20px: "aa " is 36.006px
    // wide, so the 40px container wraps after the first word and both lines
    // stay exactly one used line-height tall. The empty inline-block forces
    // the per-word flex-row path instead of the whole-container shaped leaf.
    assert_close(rect.height, 2.0 * LINE_HEIGHT, "two wrapped lines");
}

/// Parsing keeps the full keyword set plus lengths and percentages, and
/// invalid declarations preserve the earlier cascade winner.
#[test]
fn vertical_align_parses_keywords_lengths_and_rejects_invalid_values() {
    let tree = parse_html(
        r#"<style>
            html,body{margin:0}
            #kw{vertical-align:super}
            #baseline-kw{vertical-align:baseline}
            #px{vertical-align:3px;vertical-align:10px}
            #em{vertical-align:10px;vertical-align:0.5em}
            #percent{vertical-align:10px;vertical-align:50%}
            #invalid{vertical-align:10px;vertical-align:bogus}
            #initial{vertical-align:10px;vertical-align:initial}
            #unsupported-unit{vertical-align:10vw}
        </style>
        <span id="kw"></span><span id="baseline-kw"></span><span id="px"></span>
        <span id="em"></span><span id="percent"></span><span id="invalid"></span>
        <span id="initial"></span><span id="unsupported-unit"></span>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let align = |id: &str| {
        laid.styles[&tree.get_element_by_id(id).unwrap()].vertical_align
    };
    assert_eq!(align("kw"), Some(VerticalAlign::Super));
    assert_eq!(align("baseline-kw"), Some(VerticalAlign::Baseline));
    assert_eq!(align("px"), Some(VerticalAlign::Length(obscura_render::Dimension::Px(10.0))));
    assert_eq!(align("em"), Some(VerticalAlign::Length(obscura_render::Dimension::Em(0.5))));
    assert_eq!(
        align("percent"),
        Some(VerticalAlign::Length(obscura_render::Dimension::Percent(0.5)))
    );
    assert_eq!(
        align("invalid"),
        Some(VerticalAlign::Length(obscura_render::Dimension::Px(10.0))),
        "an invalid declaration must keep the earlier winner"
    );
    assert_eq!(align("initial"), None, "initial resets to baseline");
    assert_eq!(
        align("unsupported-unit"),
        None,
        "viewport units are not accepted for the baseline shift"
    );
    for value in [
        "baseline", "sub", "super", "text-top", "middle", "top", "bottom", "text-bottom",
        "10px", "-3px", ".5em", "1ex", "50%",
    ] {
        assert!(
            supports_declaration("vertical-align", value),
            "vertical-align: {value} must be supported"
        );
    }
    for value in ["bogus", "10", "1e99px", "10px 20px", "10s", "50px bogus"] {
        assert!(
            !supports_declaration("vertical-align", value),
            "vertical-align: {value} must be rejected"
        );
    }
}

/// The HTML UA sheet gives `sub` and `sup` their baseline shifts (#56):
/// their text moves like an authored `vertical-align` against the plain
/// neighbor word.
#[test]
fn ua_sub_and_sup_shift_their_text() {
    for (tag, align, expected) in [("sup", VerticalAlign::Super, 7.5), ("sub", VerticalAlign::Sub, -5.0)] {
        let tree = parse_html(&format!(
            r#"<!doctype html><style>
                html,body{{margin:0}}
                .line{{font:20px/23px monospace}}
            </style>
            <div class="line" id="row">x<{tag} id="shifted">y</{tag}></div>"#
        ));
        let laid = layout_dom(&tree, (800.0, 300.0));
        let row = tree.get_element_by_id("row").unwrap();
        let shifted = tree.get_element_by_id("shifted").unwrap();
        assert_eq!(laid.styles[&shifted].vertical_align, Some(align), "{tag}");
        let word_y = |node| laid.text_runs.get(&node).expect("per-word text runs")[0].0.y;
        let raise = word_y(tree.children(row)[0]) - word_y(tree.children(shifted)[0]);
        assert!((raise - expected).abs() <= 0.5, "{tag}: expected {expected}, got {raise}");
    }
}

/// A `sup`/`sub` whose own strut fits inside the paragraph's (the common
/// `sup { line-height: 1 }` reset) keeps the paragraph on the shaped-run
/// path: the box is folded and moved by its shift, and the line keeps its
/// height (Chromium: 25.594px with and without the shift).
#[test]
fn fitting_sup_and_sub_fold_and_move_by_their_shift() {
    let html = |align: &str| {
        format!(
            r#"<!doctype html><style>
                html,body{{margin:0}}
                p{{margin:0;font:16px/1.6 Arial;width:300px}}
                sup,sub{{line-height:1;{align}}}
            </style>
            <p id="p">Text<sup id="s">[1]</sup> more</p>
            <p id="q">Text<sub id="b">2</sub> more</p>"#
        )
    };
    let measure = |align: &str| {
        let tree = parse_html(&html(align));
        let laid = layout_dom(&tree, (800.0, 300.0));
        let element = |id: &str| tree.get_element_by_id(id).unwrap();
        let fragment = |id: &str| {
            laid.inline_fragments
                .get(&element(id))
                .and_then(|fragments| fragments.first().copied())
                .expect("the shifted box is folded into the paragraph's shaped run")
        };
        (
            laid.rects[&element("q")].y,
            fragment("s").y - laid.rects[&element("p")].y,
            fragment("b").y - laid.rects[&element("q")].y,
        )
    };
    let (plain_q, plain_sup, plain_sub) = measure("vertical-align:baseline");
    let (q, sup, sub) = measure("");
    assert_eq!(q, plain_q, "the shifted boxes do not grow the first line");
    // 0.375em and 0.25em of the paragraph's 16px font.
    assert_close(plain_sup - sup, 6.0, "sup raise");
    assert_close(sub - plain_sub, 4.0, "sub lower");
}
