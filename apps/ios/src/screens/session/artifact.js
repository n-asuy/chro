// Body of WKWebView.callAsyncJavaScript. Parse in an inert template. Never
// attach these nodes or serialize them back into an HTML parser. In particular,
// no link hints, refresh, embeds, event handlers, SVG animation or foreignObject.
// Inline styles are allowed. The shell's CSP blocks all resource loads.
const template = document.createElement("template");
template.innerHTML = source;
const html = new Set(("article aside main section nav header footer div span style " +
    "h1 h2 h3 h4 h5 h6 p br hr strong b i u em small big mark sub sup s del ins " +
    "ol ul li dl dt dd pre code kbd blockquote q table caption colgroup col " +
    "thead tbody tfoot tr th td figure figcaption button label summary details " +
    "time address progress meter").split(" "));
const svg = new Set(("svg g defs path rect circle ellipse line polyline polygon " +
    "text tspan title desc style linearGradient radialGradient stop clipPath mask " +
    "pattern marker").split(" "));
const attrs = new Set(("class id style dir lang colspan rowspan open value max min " +
    "viewBox preserveAspectRatio width height x y dx dy x1 y1 x2 y2 cx cy r rx ry " +
    "d points transform fill fill-opacity fill-rule opacity color stroke stroke-width " +
    "stroke-opacity stroke-linecap stroke-linejoin stroke-dasharray stroke-dashoffset " +
    "text-anchor dominant-baseline font-family font-size font-weight font-style " +
    "letter-spacing offset stop-color stop-opacity gradientUnits gradientTransform " +
    "fx fy clip-path clip-rule mask marker-start marker-mid marker-end refX refY " +
    "markerWidth markerHeight orient patternUnits patternTransform").split(" "));
const ns = "http://www.w3.org/2000/svg";
let remaining = 5000;
function copy(node, parent, depth) {
    if (--remaining < 0 || depth > 80) throw Error("Artifact too complex");
    if (node.nodeType === Node.TEXT_NODE) {
        parent.append(node.data);
        return;
    }
    const name = node.localName;
    const vector = node.namespaceURI === ns;
    if (!(vector ? svg : html).has(name)) return;
    const clean = vector ? document.createElementNS(ns, name) : document.createElement(name);
    for (const attr of node.attributes) {
        if (attrs.has(attr.name)) clean.setAttribute(attr.name, attr.value);
    }
    for (const child of node.childNodes) copy(child, clean, depth + 1);
    parent.append(clean);
}

const fragment = document.createDocumentFragment();
if (svgOnly) {
    const root = template.content.firstElementChild;
    if (root?.namespaceURI !== ns || root.localName !== "svg") return null;
    copy(root, fragment, 0);
    const drawing = fragment.firstElementChild;
    if (!drawing.hasAttribute("viewBox") && drawing.width.baseVal.value && drawing.height.baseVal.value) {
        drawing.setAttribute("viewBox", "0 0 " + drawing.width.baseVal.value + " " + drawing.height.baseVal.value);
    }
    if (drawing.hasAttribute("viewBox")) {
        drawing.style.width = "100%";
        drawing.style.height = "auto";
    }
} else {
    for (const node of template.content.childNodes) copy(node, fragment, 0);
}
// A script-only document has no static preview. Let chat show its source.
if (![...fragment.childNodes].some(node => node.nodeType === Node.TEXT_NODE
    ? node.data.trim() : node.localName !== "style")) return null;
document.body.replaceChildren(fragment);
const body = document.body.getBoundingClientRect();
return {
    width: Math.max(innerWidth, document.body.scrollWidth),
    height: Math.ceil(Math.max(body.bottom, document.body.scrollHeight))
};
