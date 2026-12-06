//! Static HTML, CSS and script fragments for the exported page. They are inlined
//! on purpose: no CDN, no external font, no remote image, no fetch. The file must
//! render identically with no network at all.

pub(super) const HEAD_OPEN: &str =
    "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>";

pub(super) const HEAD_CLOSE: &str = "</title>\n<style>\n\
:root { color-scheme: light dark; --fg: #111; --muted: #667; --bg: #fff; --line: #dde; }\n\
@media (prefers-color-scheme: dark) { :root { --fg: #e8e8ea; --muted: #9aa; --bg: #16161a; --line: #333; } }\n\
body { margin: 0; padding: 24px; background: var(--bg); color: var(--fg);\n\
  font: 14px/1.5 ui-sans-serif, system-ui, -apple-system, Segoe UI, Roboto, sans-serif; }\n\
h1 { font-size: 18px; margin: 0 0 4px; word-break: break-all; }\n\
h2 { font-size: 12px; text-transform: uppercase; letter-spacing: .06em; color: var(--muted); margin: 12px 0 6px; }\n\
.sub { color: var(--muted); margin: 0 0 12px; }\n\
.warn { border-left: 3px solid #f59e0b; background: #f59e0b22; padding: 8px 12px; margin: 0 0 12px; }\n\
svg { width: 100%; height: auto; max-height: 78vh; display: block; }\n\
.ring { fill: none; stroke: var(--line); stroke-dasharray: 2 6; }\n\
.edge { stroke-width: 1.6; }\n\
.node circle { fill: var(--bg); stroke: var(--fg); stroke-width: 2; }\n\
.node.focus circle { fill: #3b82f6; stroke: #3b82f6; }\n\
.node text { text-anchor: middle; font-size: 13px; fill: var(--fg); }\n\
.node text.loc { font-size: 10px; fill: var(--muted); }\n\
.node { cursor: pointer; }\n\
.dim { opacity: .07; }\n\
.legend { border-top: 1px solid var(--line); padding-top: 8px; }\n\
.legend ul { list-style: none; margin: 0; padding: 0; display: flex; flex-wrap: wrap; gap: 4px 18px; }\n\
.legend li { display: flex; align-items: center; gap: 6px; color: var(--muted); }\n\
.swatch { width: 22px; height: 3px; border-radius: 2px; display: inline-block; }\n\
.swatch.dash { background: none; border-top: 3px dashed var(--fg); }\n\
.swatch.solid { background: var(--fg); }\n\
</style>\n</head>\n<body>\n";

/// The provenance half of the legend. Constant, and always shown: a viewer
/// must be able to tell at a glance which edges are framework inferences
/// (`docs/FRAMEWORKS.md`, ADR 0007) — an inferred `registeredas` must never
/// look like a parsed fact.
pub(super) const LEGEND_PROVENANCE: &str = "</ul>\n<h2>Provenance and confidence</h2><ul>\n\
<li><span class=\"swatch solid\"></span>solid — extracted or resolved: parsed from the source</li>\n\
<li><span class=\"swatch dash\"></span>dashed — heuristic: inferred by framework recognition, not a parsed fact</li>\n\
<li>opacity — confidence (exact, high, medium, low); hover an edge for the exact value</li>\n\
</ul></div>\n";

// Hand-written, dependency-free: click (or keyboard-focus) a node to keep
// only its incident edges lit. No pan/zoom library, no package.
pub(super) const FOOT: &str = "<script>\n\
(function () {\n\
  var svg = document.getElementById('g');\n\
  var edges = svg.querySelectorAll('.edge');\n\
  var active = null;\n\
  function apply(id) {\n\
    active = id;\n\
    for (var i = 0; i < edges.length; i++) {\n\
      var e = edges[i];\n\
      var on = !id || e.dataset.from === id || e.dataset.to === id;\n\
      e.classList.toggle('dim', !on);\n\
    }\n\
  }\n\
  svg.addEventListener('click', function (ev) {\n\
    var g = ev.target.closest('.node');\n\
    apply(g && g.dataset.id !== active ? g.dataset.id : null);\n\
  });\n\
})();\n\
</script>\n</body>\n</html>\n";
