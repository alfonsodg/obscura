//! `vertical-align` in the inline line-box model (CSS 2.2 section 10.8.1).
//!
//! The fixtures use Liberation Mono (`monospace`) at a fixed used line-height
//! so every expectation is deterministic from the face's own metrics:
//! ascent 1705/2048em, descent 615/2048em, no line gap. At `20px/23px` the
//! strut places the baseline `16.822265625`px below the line-box top and
//! reserves `6.177734375`px below it. A baseline-aligned replaced box puts
//! its bottom margin edge on that baseline, so beside a 40px image a 10px
//! image sits at y=30 and the row grows to `40 + 6.1777` the way Chrome's
//! reference geometry in the linked issue does (44px at DejaVu metrics).
//!
//! Every asserted rect value is pre-rounded to a whole pixel: taffy runs
//! with its default `use_rounding` configuration, so `layout()` reports the
//! final geometry rounded to integer pixels with halves rounding up
//! (`(value + 0.5).floor()`, and sizes via the rounded cumulative edges).
//! The unrounded derivations are kept in the comments next to each assert.

#![cfg(feature = "paint")]

use obscura_dom::tree_sink::parse_html;
use obscura_render::layout_dom;
use obscura_render::style::supports_declaration;
use obscura_render::VerticalAlign;

/// Strut metrics of the shared `.line` fixture style (`font:20px/23px
/// monospace`), derived the same way `TextEngine::line_strut` derives them.
const STRUT_ASCENT: f32 = 16.822_266;
const STRUT_DESCENT: f32 = 6.177_734;
const LINE_HEIGHT: f32 = 23.0;

/// Taffy's final-layout pixel rounding: halves round up.
fn round_px(value: f32) -> f32 {
    (value + 0.5).floor()
}

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < 0.01,
        "{what}: expected {expected}, got {actual}"
    );
}

/// The reference shape from the issue: a 10x10 image beside a 40x40 image.
/// Baseline alignment must sit the small image's bottom margin edge on the
/// shared baseline (the 40px image's bottom), and the line box must reserve
/// the strut's descent below it instead of ending at the tallest item.
#[test]
fn baseline_puts_replaced_boxes_on_the_shared_baseline() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
        </style>
        <div class="line" id="row"><img id="big" width="40" height="40"><img id="small" width="10" height="10"></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let rect = |id: &str| laid.rects[&tree.get_element_by_id(id).unwrap()];
    let row = rect("row");
    let big = rect("big");
    let small = rect("small");
    assert_eq!((big.width, big.height), (40.0, 40.0));
    assert_eq!((small.width, small.height), (10.0, 10.0));
    // The 40px image is the tallest baseline participant, so it starts at the
    // line-box top and its bottom margin edge defines the baseline.
    assert_eq!(big.y - row.y, 0.0);
    assert_eq!(small.y - row.y, 30.0, "the small image must sit on the baseline");
    // The line box keeps the strut's descent below the baseline: unrounded
    // 40 + 6.177734, which taffy reports as the pixel-rounded 46.
    assert_eq!(
        row.height,
        round_px(40.0 + STRUT_DESCENT),
        "row height reserves the strut descent",
    );
}

/// Every keyword positions the same 10x10 image against the same 40x40
/// neighbor, mirroring the per-keyword reference table in the issue.
/// Positions are measured relative to the row's top.
#[test]
fn vertical_align_keywords_place_replaced_boxes() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
            img{width:10px;height:10px}
            .big{width:40px;height:40px}
            #baseline{vertical-align:baseline}
            #top{vertical-align:top}
            #bottom{vertical-align:bottom}
            #middle{vertical-align:middle}
            #sub{vertical-align:sub}
            #super{vertical-align:super}
            #text-top{vertical-align:text-top}
            #text-bottom{vertical-align:text-bottom}
        </style>
        <div class="line" id="row-baseline"><img class="big"><img id="baseline"></div>
        <div class="line" id="row-top"><img class="big"><img id="top"></div>
        <div class="line" id="row-bottom"><img class="big"><img id="bottom"></div>
        <div class="line" id="row-middle"><img class="big"><img id="middle"></div>
        <div class="line" id="row-sub"><img class="big"><img id="sub"></div>
        <div class="line" id="row-super"><img class="big"><img id="super"></div>
        <div class="line" id="row-text-top"><img class="big"><img id="text-top"></div>
        <div class="line" id="row-text-bottom"><img class="big"><img id="text-bottom"></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 600.0));
    let rect = |id: &str| laid.rects[&tree.get_element_by_id(id).unwrap()];
    let offset = |row: &str, item: &str| rect(item).y - rect(row).y;
    // The 40px neighbor anchors the line baseline at 40px from the row top.
    assert_eq!(offset("row-baseline", "baseline"), 30.0, "baseline: bottom edge on baseline");
    assert_eq!(offset("row-top", "top"), 0.0, "top: line-box top");
    // `bottom` aligns with the line-box bottom, which the 40px neighbor and
    // the strut's descent define: the 10px box ends at unrounded 40 +
    // 6.177734, pixel-rounded to 46.
    let bottom = rect("bottom");
    assert_eq!(
        bottom.y + bottom.height - rect("row-bottom").y,
        round_px(40.0 + STRUT_DESCENT),
        "bottom: line-box bottom",
    );
    // `middle` centers the box on half the parent x-height above the
    // baseline: midpoint at unrounded 40 - 20 * 0.5283 / 2 = 34.717; the
    // 10px box starts at 29.717, which rounds to a 30px top, so the
    // rounded midpoint is 35.
    let middle = rect("middle");
    assert_eq!(
        middle.y + middle.height / 2.0 - rect("row-middle").y,
        35.0,
        "middle: midpoint at baseline minus half the x-height",
    );
    // `sub` lowers the box's baseline by the parent font-size / 5 + 1 (as
    // Chromium does): its bottom edge lands 5px below the line baseline.
    assert_eq!(offset("row-sub", "sub"), 35.0, "sub: lowered by font-size / 5 + 1");
    // `super` raises by the parent font-size / 3 + 1 in 1/64px units
    // (7.65625px): Chromium places the box at 22.344, pixel-rounded to 22.
    assert_eq!(offset("row-super", "super"), 22.0, "super: raised by font-size / 3 + 1");
    // `text-top` puts the box's top at the parent font box top: 17px fitted
    // ascent above the baseline.
    assert_eq!(offset("row-text-top", "text-top"), 23.0, "text-top: parent font box top");
    // `text-bottom` puts the box's bottom at the parent font box bottom: 6px
    // fitted descent below the baseline.
    assert_eq!(offset("row-text-bottom", "text-bottom"), 36.0, "text-bottom: parent font box bottom");
}

/// Lengths, percentages, and font-relative lengths resolve to baseline
/// shifts; percentages use the element's own used line-height. A lowered box
/// must grow the line box to contain it.
#[test]
fn vertical_align_lengths_and_percentages_shift_replaced_boxes() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
            img{width:10px;height:10px}
            .big{width:40px;height:40px}
            #px{vertical-align:10px}
            #negative{vertical-align:-10px}
            #percent{vertical-align:50%}
            #em{vertical-align:0.5em}
            #ex{vertical-align:0.25ex}
        </style>
        <div class="line" id="row-px"><img class="big"><img id="px"></div>
        <div class="line" id="row-negative"><img class="big"><img id="negative"></div>
        <div class="line" id="row-percent"><img class="big"><img id="percent"></div>
        <div class="line" id="row-em"><img class="big"><img id="em"></div>
        <div class="line" id="row-ex"><img class="big"><img id="ex"></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 600.0));
    let rect = |id: &str| laid.rects[&tree.get_element_by_id(id).unwrap()];
    let offset = |row: &str, item: &str| rect(item).y - rect(row).y;
    // +10px raises the box by 10px: bottom edge at 40 - 10 = 30.
    assert_eq!(offset("row-px", "px"), 20.0, "10px raise");
    // -10px lowers the box by 10px: bottom edge at 40 + 10 = 50, and the
    // line box must grow to hold it instead of clipping the flow.
    assert_eq!(offset("row-negative", "negative"), 40.0, "10px lower");
    assert_eq!(
        rect("row-negative").height,
        50.0,
        "a lowered box grows the line box to fit its bottom edge",
    );
    // 50% of the element's own 23px line-height raises it by 11.5px: the
    // unrounded offset 18.5 reports as the pixel-rounded 19 (halves round
    // up), proving the percentage resolved against the used line-height
    // rather than the font-size (which would sit at 30 - 10 = 20).
    assert_eq!(offset("row-percent", "percent"), 19.0, "50% of line-height");
    // 0.5em of the element's font-size raises it by 10px.
    assert_eq!(offset("row-em", "em"), 20.0, "0.5em raise");
    // 0.25ex is a quarter of the Liberation x-height fraction of the em:
    // unrounded 40 - 10 - 2.642 = 27.358, pixel-rounded to 27.
    assert_eq!(
        offset("row-ex", "ex"),
        round_px(40.0 - 10.0 - 20.0 * 0.528_320_3 * 0.25),
        "0.25ex raise",
    );
}

/// `sub`/`super` on inline text must raise/lower the glyphs and grow the
/// line box; before the fix the line never grew past the plain-run height.
/// The shift is authored as an inline style so the fixture measures the
/// line-box model alone, independent of selector matching.
#[test]
fn super_and_sub_shift_text_and_grow_the_line_box() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
        </style>
        <div class="line" id="plain">x</div>
        <div class="line" id="raised">x<span style="vertical-align:super">y</span></div>
        <div class="line" id="lowered">x<span style="vertical-align:sub">y</span></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let height = |id: &str| laid.rects[&tree.get_element_by_id(id).unwrap()].height;
    assert_eq!(height("plain"), LINE_HEIGHT, "plain text line height");
    // super raises the shifted words' baseline by font-size / 3 + 1
    // (7.65625px): the line box grows from 23 to 30.656, as in Chromium,
    // reported as the pixel-rounded 31.
    assert_eq!(height("raised"), 31.0, "super grows the line box");
    // sub lowers the shifted words' baseline by font-size / 5 + 1 (5px): the extra
    // descent below the baseline grows the line box from 23 to 28.
    assert_eq!(height("lowered"), 28.0, "sub grows the line box");
}

/// An inline-block's baseline is its first line's text baseline, not its
/// bottom margin edge: beside a 40px image its label text shares the image's
/// baseline.
#[test]
fn inline_block_text_participates_through_its_own_baseline() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
            img{width:40px;height:40px}
            #chip{display:inline-block}
        </style>
        <div class="line"><img id="big"><span id="chip">x</span></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let rect = |id: &str| laid.rects[&tree.get_element_by_id(id).unwrap()];
    let chip = rect("chip");
    // The chip's content baseline sits at 40 (the image's bottom margin
    // edge), so its box top is one strut ascent above it: unrounded
    // 40 - 16.822266 = 23.177734, reported as the pixel-rounded 23.
    assert_eq!(
        chip.y,
        round_px(40.0 - STRUT_ASCENT),
        "inline-block top is its first-line baseline minus the strut ascent",
    );
    assert_eq!(chip.height, LINE_HEIGHT, "inline-block keeps its content height");
}

/// Pure text mixed with an atomic inline keeps exact line geometry: the
/// per-word baseline participation must not change wrapped line heights.
#[test]
fn wrapped_text_lines_keep_their_line_heights() {
    let tree = parse_html(
        r#"<!doctype html><style>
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
        r#"<!doctype html><style>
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

/// A shifted span's box sits 7.656px above a plain span on the same line
/// (Chromium: font-size / 3 + 1 at 20px). The shifted box sticks out of the
/// line box, which stays on the shaped-run path and grows by the overflow.
#[test]
fn shifted_span_words_move_against_neighbor_text() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
        </style>
        <div class="line">x<span id="base">y</span><span id="shifted" style="vertical-align:super">z</span></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let top = |id: &str| laid.inline_fragments[&tree.get_element_by_id(id).unwrap()][0].y;
    assert_folded(&laid, &tree, "shifted");
    assert_close(top("base") - top("shifted"), 7.656, "the raised box moved up by font-size / 3 + 1");
}

/// Stylesheets are the authored path for `vertical-align` on real pages, so
/// a cascade rule must drive the same shift as an inline style.
#[test]
fn stylesheet_rule_shifts_span_words_like_inline_style() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            .line{font:20px/23px monospace}
            #shifted{vertical-align:super}
        </style>
        <div class="line">x<span id="base">y</span><span id="shifted">z</span></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let top = |id: &str| laid.inline_fragments[&tree.get_element_by_id(id).unwrap()][0].y;
    assert_close(
        top("base") - top("shifted"),
        7.656,
        "a cascade rule must shift the span's box like an inline style",
    );
}

/// The HTML UA sheet gives `sub` and `sup` their baseline shifts (#56):
/// their text moves like an authored `vertical-align` against the plain
/// neighbor word.
#[test]
fn ua_sub_and_sup_shift_their_text() {
    for (tag, align, expected) in [("sup", VerticalAlign::Super, 7.656), ("sub", VerticalAlign::Sub, -5.0)] {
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
        // Text runs are pixel-rounded.
        assert!((raise - expected).abs() <= 1.0, "{tag}: expected {expected}, got {raise}");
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
    // font-size / 3 + 1 and font-size / 5 + 1 of the paragraph's 16px font.
    // (6.333 and 4.2 in 1/64px layout units).
    assert_close(plain_sup - sup, 6.328_125, "sup raise");
    assert_close(sub - plain_sub, 4.187_5, "sub lower");
}

/// The #43 shape in quirks mode with a zero-size font (no strut): a 10px
/// image beside a 40px image sits on the shared baseline, and the line is
/// exactly as tall as the tall image.
#[test]
fn quirks_small_image_sits_on_the_baseline_of_a_tall_one() {
    let tree = parse_html(
        r#"<body style="margin:0"><div id="box" style="font:0/0 a"><img id="i1" style="height:10px;width:10px"><img id="i2" style="height:40px;width:10px"></div>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let rect = |id: &str| laid.rects[&tree.get_element_by_id(id).unwrap()];
    assert_eq!(rect("i1").y - rect("box").y, 30.0, "small image on the baseline");
    assert_eq!(rect("box").height, 40.0, "line is as tall as the tall image");
}

/// A default `sup` at a fixed line-height grows the line box (Chromium:
/// 28.328px for Arial 16px/23px, where the superscript sticks out above).
#[test]
fn default_sup_grows_a_fixed_height_line() {
    let tree = parse_html(
        r#"<!doctype html><style>html,body{margin:0}p{margin:0;font:16px/23px Arial;width:300px}</style>
        <p id="p">Text<sup>1</sup> more</p>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let height = laid.rects[&tree.get_element_by_id("p").unwrap()].height;
    assert!((height - 28.328).abs() <= 1.0, "line grows to about 28.3, got {height}");
}

/// A folded box's text is part of its paragraph's shaped run. A box on the
/// per-word path has its own text runs (and a taffy node per word).
fn assert_folded(laid: &obscura_render::DomLayout, tree: &obscura_dom::tree::DomTree, id: &str) {
    let element = tree.get_element_by_id(id).unwrap();
    for child in tree.children(element) {
        assert!(
            !laid.text_runs.contains_key(&child),
            "{id} left the shaped-run path: its text has per-word runs",
        );
    }
}

/// A `sup`/`sub` that overflows the line by a hair keeps the paragraph on the
/// shaped-run path and grows the line box by exactly the overflow, as Chromium
/// does. Taffy rounds the paragraph's own rect, so the line height is read as
/// the distance between two shifted boxes of the same paragraph (one per line,
/// split by a `<br>`). Expected values were measured in Chromium 1260.
#[test]
fn near_fit_sup_grows_the_line_by_the_overflow_and_stays_folded() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            p{margin:0;font:16px/1.5 Arial;width:300px}
            sup,sub{line-height:1}
        </style>
        <p>Text<sup id="a1">[1]</sup> more<br>Text<sup id="a2">[2]</sup> more</p>
        <p>Text<sup id="f1" style="line-height:1.2">[1]</sup> more<br>Text<sup id="f2" style="line-height:1.2">[2]</sup> more</p>
        <p style="font:20px/1.2 Arial">Text<sup id="g1" style="font-size:80%">[1]</sup> more<br>Text<sup id="g2" style="font-size:80%">[2]</sup> more</p>
        <p style="font:20px/1.2 Arial">Text<sup id="h1" style="font-size:12px">[1]</sup> more<br>Text<sup id="h2" style="font-size:12px">[2]</sup> more</p>
        <p>Text<sub id="b1">2</sub> more<br>Text<sub id="b2">3</sub> more</p>
        <p>Text<sup id="m1">[1]</sup><sub id="m2">2</sub> more<br>Text<sub id="m3">3</sub> more</p>
        <p>Text<sup id="n1">[1]<sup id="n2">[2]</sup></sup> more<br>Text<sub id="n3">3</sub> more</p>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let y = |id: &str| {
        laid.inline_fragments
            .get(&tree.get_element_by_id(id).unwrap())
            .and_then(|fragments| fragments.first().copied())
            .unwrap_or_else(|| panic!("{id} is folded into the paragraph's shaped run"))
            .y
    };
    for id in ["a1", "a2", "f1", "f2", "g1", "g2", "h1", "h2", "b1", "b2", "m1", "m2", "m3", "n1", "n2", "n3"] {
        assert_folded(&laid, &tree, id);
    }
    for (first, second, distance) in [
        ("a1", "a2", 24.328),
        ("f1", "f2", 25.328),
        ("g1", "g2", 25.656),
        ("h1", "h2", 24.0),
        ("b1", "b2", 24.0),
        ("m1", "m3", 34.516),
        ("m1", "m2", 10.516),
        ("n1", "n3", 34.515),
    ] {
        assert_close(y(second) - y(first), distance, &format!("{first} to {second}"));
    }
}

/// The lines of one wrapped paragraph grow only where a shifted box overflows.
/// Chromium 1260: the lines carrying a sup are 24.328px tall, the sub line and
/// the plain line 24px.
#[test]
fn near_fit_lines_grow_only_where_a_shifted_box_overflows() {
    let tree = parse_html(
        r#"<!doctype html><style>
            html,body{margin:0}
            p{margin:0;font:16px/1.5 Arial;width:140px}
            sup,sub{line-height:1}
        </style>
        <p id="w">Text<sup id="w1">[1]</sup> aaa bbb ccc ddd eee<sub id="w2">2</sub> fff ggg hhh iii jjj kkk<sup id="w3">[3]</sup> lll mmm nnn ooo</p>"#,
    );
    let laid = layout_dom(&tree, (800.0, 300.0));
    let y = |id: &str| {
        laid.inline_fragments
            .get(&tree.get_element_by_id(id).unwrap())
            .and_then(|fragments| fragments.first().copied())
            .unwrap_or_else(|| panic!("{id} is folded into the paragraph's shaped run"))
            .y
    };
    for id in ["w1", "w2", "w3"] {
        assert_folded(&laid, &tree, id);
    }
    assert_close(y("w2") - y("w1"), 34.516, "sup line (24.328) then the sub offset");
    assert_close(y("w3") - y("w1"), 48.328, "sup line plus the plain sub line");
}
