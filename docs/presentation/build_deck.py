"""Builds the final-presentation deck: python3 build_deck.py -> scriptorium_presentation.pptx.

Native shapes only (editable in PowerPoint); screenshots come from assets/ (2x captures of the
running application). Colour code used in every diagram: Model green, View blue, Controller amber.
"""

from pathlib import Path

from lxml import etree
from pptx import Presentation
from pptx.dml.color import RGBColor
from pptx.enum.shapes import MSO_CONNECTOR, MSO_SHAPE
from pptx.enum.text import MSO_ANCHOR, PP_ALIGN
from pptx.util import Emu, Inches, Pt

HERE = Path(__file__).parent
ASSETS = HERE / "assets"

INK = RGBColor(0x1D, 0x29, 0x39)
INK2 = RGBColor(0x47, 0x54, 0x67)
MUTED = RGBColor(0x66, 0x70, 0x85)
BAR = RGBColor(0x1F, 0x26, 0x30)
PAGE = RGBColor(0xF2, 0xF4, 0xF7)
LINE = RGBColor(0xD0, 0xD5, 0xDD)
WHITE = RGBColor(0xFF, 0xFF, 0xFF)
GREEN = RGBColor(0x1F, 0x7A, 0x43)
GREEN_T = RGBColor(0xEC, 0xF6, 0xEF)
BLUE = RGBColor(0x17, 0x5C, 0xD3)
BLUE_T = RGBColor(0xEF, 0xF4, 0xFF)
AMBER = RGBColor(0xB5, 0x47, 0x08)
AMBER_T = RGBColor(0xFF, 0xF6, 0xED)
RED = RGBColor(0xB4, 0x23, 0x18)
SLATE_T = RGBColor(0xE4, 0xE7, 0xEC)

MODEL, VIEW, CTRL = (GREEN, GREEN_T), (BLUE, BLUE_T), (AMBER, AMBER_T)
SANS, MONO = "Arial", "Consolas"

prs = Presentation()
prs.slide_width, prs.slide_height = Inches(13.333), Inches(7.5)
BLANK = prs.slide_layouts[6]
W, H = prs.slide_width, prs.slide_height


# ---------- helpers ----------
def text(slide, x, y, w, h, runs, size=16, color=INK, bold=False, align=PP_ALIGN.LEFT,
         anchor=MSO_ANCHOR.TOP, font=SANS, spacing=1.1, after=0):
    """runs: str, or list of paragraphs; a paragraph is a str or a list of (text, {fmt}) runs."""
    box = slide.shapes.add_textbox(x, y, w, h)
    tf = box.text_frame
    tf.word_wrap = True
    tf.vertical_anchor = anchor
    for m in ("margin_left", "margin_right", "margin_top", "margin_bottom"):
        setattr(tf, m, 0)
    paras = [runs] if isinstance(runs, str) else runs
    for i, para in enumerate(paras):
        p = tf.paragraphs[0] if i == 0 else tf.add_paragraph()
        p.alignment = align
        p.line_spacing = spacing
        p.space_after = Pt(after)
        for chunk in ([(para, {})] if isinstance(para, str) else para):
            t, fmt = chunk if isinstance(chunk, tuple) else (chunk, {})
            r = p.add_run()
            r.text = t
            f = r.font
            f.name = fmt.get("font", font)
            f.size = Pt(fmt.get("size", size))
            f.bold = fmt.get("bold", bold)
            f.italic = fmt.get("italic", False)
            f.color.rgb = fmt.get("color", color)
    return box


def box(slide, x, y, w, h, fill=WHITE, line=LINE, radius=True, weight=1.0):
    shp = slide.shapes.add_shape(MSO_SHAPE.ROUNDED_RECTANGLE if radius else MSO_SHAPE.RECTANGLE,
                                 x, y, w, h)
    if radius:
        shp.adjustments[0] = 0.08
    shp.shadow.inherit = False
    if fill is None:
        shp.fill.background()
    else:
        shp.fill.solid()
        shp.fill.fore_color.rgb = fill
    if line is None:
        shp.line.fill.background()
    else:
        shp.line.color.rgb = line
        shp.line.width = Pt(weight)
    shp.text_frame.text = ""
    return shp


def arrow(slide, x1, y1, x2, y2, color=INK2, weight=1.75, dash=False):
    c = slide.shapes.add_connector(MSO_CONNECTOR.STRAIGHT, x1, y1, x2, y2)
    c.line.color.rgb = color
    c.line.width = Pt(weight)
    ln = c.line._get_or_add_ln()
    if dash:
        ln.append(etree.fromstring('<a:prstDash xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" val="dash"/>'))
    ln.append(etree.fromstring('<a:tailEnd xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" type="triangle" w="med" len="med"/>'))
    return c


def picture(slide, name, x, y, w=None, h=None, crop=(0, 0, 0, 0), border=True):
    """crop = (left, top, right, bottom) fractions. Give w or h; the other keeps the aspect."""
    from PIL import Image
    iw, ih = Image.open(ASSETS / name).size
    l, t, r, b = crop
    aspect = (iw * (1 - l - r)) / (ih * (1 - t - b))
    if w is not None and h is None:
        h = int(w / aspect)
    elif h is not None and w is None:
        w = int(h * aspect)
    pic = slide.shapes.add_picture(str(ASSETS / name), x, y, w, h)
    pic.crop_left, pic.crop_top, pic.crop_right, pic.crop_bottom = l, t, r, b
    if border:
        pic.line.color.rgb = LINE
        pic.line.width = Pt(0.75)
    return pic


def new_slide(title, number, subtitle=None, bg=WHITE):
    s = prs.slides.add_slide(BLANK)
    s.background.fill.solid()
    s.background.fill.fore_color.rgb = bg
    if title:
        text(s, Inches(0.6), Inches(0.42), Inches(12.1), Inches(0.7), title, size=30, bold=True)
    if subtitle:
        text(s, Inches(0.6), Inches(1.08), Inches(12.1), Inches(0.45), subtitle, size=16, color=MUTED)
    # footer: product mark + architecture, page number
    text(s, Inches(0.6), Inches(7.02), Inches(6), Inches(0.3),
         [[("Scriptorium", {"bold": True, "color": INK2}), ("   ·   Group 1   ·   MVC architecture", {"color": MUTED})]],
         size=10)
    text(s, Inches(11.73), Inches(7.02), Inches(1), Inches(0.3), str(number), size=10, color=MUTED,
         align=PP_ALIGN.RIGHT)
    return s


def notes(slide, body):
    slide.notes_slide.notes_text_frame.text = body.strip()


def layer_box(slide, x, y, w, h, kind, title, lines, title_size=18, size=13):
    stroke, fill = kind
    b = box(slide, x, y, w, h, fill=fill, line=stroke, weight=1.75)
    text(slide, x + Inches(0.2), y + Inches(0.14), w - Inches(0.4), Inches(0.4), title,
         size=title_size, bold=True, color=stroke)
    if lines:
        text(slide, x + Inches(0.2), y + Inches(0.56), w - Inches(0.4), h - Inches(0.66), lines,
             size=size, color=INK, after=3)
    return b


def chip(slide, x, y, label, kind, w=Inches(0.42)):
    stroke, _ = kind
    c = slide.shapes.add_shape(MSO_SHAPE.OVAL, x, y, w, w)
    c.shadow.inherit = False
    c.fill.solid()
    c.fill.fore_color.rgb = stroke
    c.line.fill.background()
    tf = c.text_frame
    tf.margin_left = tf.margin_right = tf.margin_top = tf.margin_bottom = 0
    p = tf.paragraphs[0]
    p.alignment = PP_ALIGN.CENTER
    r = p.add_run()
    r.text = label
    r.font.size, r.font.bold, r.font.name = Pt(14), True, SANS
    r.font.color.rgb = WHITE
    tf.vertical_anchor = MSO_ANCHOR.MIDDLE
    return c


# ---------- 1. Title ----------
s = prs.slides.add_slide(BLANK)
s.background.fill.solid()
s.background.fill.fore_color.rgb = BAR
mark = box(s, Inches(0.8), Inches(0.9), Inches(0.62), Inches(0.62), fill=GREEN, line=None)
text(s, Inches(0.8), Inches(0.9), Inches(0.62), Inches(0.62), "S", size=24, bold=True, color=WHITE,
     align=PP_ALIGN.CENTER, anchor=MSO_ANCHOR.MIDDLE)
text(s, Inches(0.8), Inches(1.85), Inches(6.4), Inches(1.0), "Scriptorium", size=54, bold=True, color=WHITE)
text(s, Inches(0.8), Inches(2.85), Inches(6.2), Inches(1.0),
     "A collaborative workspace for writing and typesetting LaTeX documents",
     size=22, color=RGBColor(0xC9, 0xD1, 0xDB), spacing=1.15)
arch = box(s, Inches(0.8), Inches(4.05), Inches(6.2), Inches(1.4), fill=RGBColor(0x2A, 0x33, 0x3F), line=None)
text(s, Inches(1.05), Inches(4.2), Inches(5.8), Inches(0.4), "Architecture", size=13,
     color=RGBColor(0xA3, 0xAD, 0xBB))
text(s, Inches(1.05), Inches(4.52), Inches(5.8), Inches(0.5),
     [[("Model", {"color": RGBColor(0x5F, 0xC7, 0x8A)}), ("-", {}), ("View", {"color": RGBColor(0x7F, 0xA8, 0xF5)}),
       ("-", {}), ("Controller", {"color": RGBColor(0xF2, 0xA3, 0x6B)}), ("  (MVC)", {})]],
     size=24, bold=True, color=WHITE)
text(s, Inches(1.05), Inches(5.0), Inches(5.8), Inches(0.4), "one process · one database · server-rendered pages",
     size=14, color=RGBColor(0xC9, 0xD1, 0xDB))
text(s, Inches(0.8), Inches(5.8), Inches(7.0), Inches(0.9),
     ["Group 1: Member A · Member B · Member C · Member D · Member E",
      "Software Architecture and Design · Final presentation · December 2026"],
     size=14, color=RGBColor(0xA3, 0xAD, 0xBB), after=4)
picture(s, "workspace.png", Inches(7.35), Inches(1.15), w=Inches(6.9), crop=(0, 0, 0.0, 0.0), border=False)
notes(s, """
Good morning. Scriptorium is a web workspace where a team writes a multi-file LaTeX document together,
builds it into a PDF and reads the errors in plain language.
We built it with the Model-View-Controller architecture: one process, one database, and every source
file in exactly one of the three layers. The next slides walk through each layer.
""")

# ---------- 2. Problem ----------
s = new_slide("Writing a group report in LaTeX hurts in four places", 2)
pains = [
    ("Builds block writing", "Typesetting a multi-file document takes seconds. A tool that compiles inside the request makes everyone wait."),
    ("Errors are unreadable", "One misspelled package produces a long compiler log. The useful line is buried, without the file it came from."),
    ("Teammates overwrite each other", "Two people save the same file; the last save silently wins and the other person's work is gone."),
    ("No way back", "After a bad edit there is no record of what the document looked like when it last worked."),
]
for i, (head, body) in enumerate(pains):
    col, row = i % 2, i // 2
    x = Inches(0.6 + col * 6.15)
    y = Inches(1.55 + row * 2.6)
    box(s, x, y, Inches(5.95), Inches(2.35), fill=PAGE, line=None)
    text(s, x + Inches(0.35), y + Inches(0.3), Inches(5.3), Inches(0.5), head, size=22, bold=True)
    text(s, x + Inches(0.35), y + Inches(0.92), Inches(5.3), Inches(1.3), body, size=16, color=INK2, spacing=1.2)
notes(s, """
We started from these four problems. Each one became a rule in the Model layer: background builds,
parsed diagnostics, version checks on every save, and immutable revisions.
""")

# ---------- 3. What it does ----------
s = new_slide("What Scriptorium does", 3)
picture(s, "workspace.png", Inches(0.6), Inches(1.45), w=Inches(8.1))
feats = [
    ("Write together", "in real time: everyone in a file sees the others' text and cursors as they type; saving is automatic."),
    ("Edit", "multi-file projects in a LaTeX editor with highlighting, a file tree, dialogs and a right-click menu."),
    ("Build", "in the background with the Tectonic TeX engine; the PDF appears next to the source."),
    ("Diagnose", "errors pinned to file and line, with a hint on how to fix them."),
    ("Keep history", "every build freezes an immutable revision; restore never rewrites history."),
    ("Share", "invite teammates by username; see who wrote each revision."),
]
y = 1.45
for head, body in feats:
    text(s, Inches(9.0), Inches(y), Inches(3.8), Inches(0.9),
         [[(head + " ", {"bold": True, "color": GREEN}), (body, {})]], size=14, spacing=1.12)
    y += 0.88
notes(s, """
Here is the workspace. Files on the left, the LaTeX editor in the middle, the PDF preview on the right.
The avatars above the editor show who else has this file open; their edits and cursors appear as they type.
The top bar has Share, History, Build history and the Build button. We will show all of this live at the end.
""")

# ---------- 4. Architecture ----------
s = new_slide("Architecture: Model-View-Controller", 4,
              "One Rust process · one database · server-rendered HTML pages (the web form of MVC, also called Model 2)")
bx, by = Inches(0.6), Inches(3.05)
box(s, bx, by, Inches(1.8), Inches(1.55), fill=PAGE, line=LINE)
text(s, bx, by + Inches(0.25), Inches(1.8), Inches(0.4), "Browser", size=18, bold=True, align=PP_ALIGN.CENTER)
text(s, bx + Inches(0.15), by + Inches(0.72), Inches(1.5), Inches(0.8), "forms, links, editor WebSocket",
     size=12, color=MUTED, align=PP_ALIGN.CENTER)
cx, cy = Inches(3.35), Inches(1.75)
layer_box(s, cx, cy, Inches(3.6), Inches(1.9), CTRL, "Controller",
          ["Routes a URL to a handler", "Resolves the signed-in user", "Checks project access",
           "Calls the Model, picks a View"])
vx, vy = Inches(3.35), Inches(4.25)
layer_box(s, vx, vy, Inches(3.6), Inches(1.9), VIEW, "View",
          ["MiniJinja HTML templates", "View structs format Model data", "CodeMirror editor in the page"])
mx, my = Inches(8.0), Inches(1.75)
layer_box(s, mx, my, Inches(3.0), Inches(4.4), MODEL, "Model",
          ["Entities and migrations", "Every business rule:", "  live rooms merging edits", "  revisions and restore",
           "  build queue and executor", "  diagnostics parsing", "  accounts and membership",
           "No HTTP, no HTML"], size=13)
db = s.shapes.add_shape(MSO_SHAPE.CAN, Inches(11.55), Inches(1.75), Inches(1.25), Inches(1.25))
db.fill.solid(); db.fill.fore_color.rgb = PAGE; db.line.color.rgb = INK2; db.shadow.inherit = False
text(s, Inches(11.45), Inches(2.2), Inches(1.45), Inches(0.6), ["Database", "metadata"], size=12, bold=False, align=PP_ALIGN.CENTER)
box(s, Inches(11.45), Inches(3.35), Inches(1.45), Inches(0.95), fill=PAGE, line=INK2)
text(s, Inches(11.45), Inches(3.47), Inches(1.45), Inches(0.75), ["File objects", "by SHA-256"], size=12,
     align=PP_ALIGN.CENTER, color=INK)
tx = box(s, Inches(11.45), Inches(4.65), Inches(1.45), Inches(0.95), fill=PAGE, line=INK2)
text(s, Inches(11.45), Inches(4.77), Inches(1.45), Inches(0.7), ["Tectonic", "child process"], size=12,
     align=PP_ALIGN.CENTER, color=INK)
# arrows
arrow(s, bx + Inches(1.8), Inches(3.35), cx, Inches(2.7), AMBER)
text(s, Inches(2.0), Inches(2.55), Inches(1.4), Inches(0.4), "1 request", size=12, color=AMBER, bold=True)
arrow(s, cx + Inches(3.6), Inches(2.7), mx, Inches(2.7), AMBER)
text(s, Inches(7.0), Inches(2.25), Inches(1.0), Inches(0.4), "2 call", size=12, color=AMBER, bold=True)
arrow(s, cx + Inches(1.8), cy + Inches(1.9), vx + Inches(1.8), vy, AMBER)
text(s, Inches(5.25), Inches(3.75), Inches(2.4), Inches(0.4), "3 select + fill view", size=12, color=AMBER, bold=True)
arrow(s, vx, Inches(5.2), bx + Inches(1.8), Inches(4.3), BLUE)
text(s, Inches(1.65), Inches(5.0), Inches(1.7), Inches(0.4), "4 HTML page", size=12, color=BLUE, bold=True)
arrow(s, mx + Inches(3.0), Inches(2.4), Inches(11.55), Inches(2.4), GREEN)
arrow(s, mx + Inches(3.0), Inches(3.8), Inches(11.45), Inches(3.8), GREEN)
arrow(s, mx + Inches(3.0), Inches(5.1), Inches(11.45), Inches(5.1), GREEN)
arrow(s, mx, Inches(5.2), vx + Inches(3.6), Inches(5.2), GREEN, dash=True)
text(s, Inches(6.95), Inches(4.65), Inches(1.05), Inches(0.55), ["data;", "live edits"], size=11, color=GREEN, align=PP_ALIGN.CENTER)
notes(s, """
Scriptorium uses MVC. Follow the numbers.
1: the browser sends a request. The Controller receives it, finds out who is signed in and checks whether
they may touch this project.
2: the Controller calls the Model. The Model holds every business rule and is the only layer that talks to
the database, the file objects or the Tectonic compiler.
3: the Controller picks a View and hands it the data.
4: the View renders the HTML page the browser shows.
Dependencies only point one way. The Controller uses the Model and the View, the View reads Model types,
and the Model uses neither. The dashed arrow is the one place the Model reaches a View without a new request:
the live room pushes every edit to the editors that have the file open.
""")

# ---------- 5. Each layer has one job ----------
s = new_slide("Each layer has its own job and its own folder", 5)
cols = [
    (MODEL, "Model", "src/model/",
     ["project · file · revision", "build · compiler · toolchain", "account · membership", "live · objects", "entity/ · migration/"],
     "Owns the data and every rule. Knows nothing about HTTP or HTML."),
    (VIEW, "View", "src/view/",
     ["templates/*.html (MiniJinja)", "view structs in mod.rs", "static/app.css · app.js", "editor.js (from frontend/)"],
     "Turns Model data into pages. It never queries the database and makes no decisions."),
    (CTRL, "Controller", "src/controller/",
     ["projects · files · builds", "revisions · accounts", "sharing · live", "Viewer extractor (session)"],
     "Parses the request, calls the Model, then renders a View or redirects. It contains no SQL and no business rules."),
]
for i, (kind, title, folder, mods, rule) in enumerate(cols):
    x = Inches(0.6 + i * 4.1)
    stroke, fill = kind
    box(s, x, Inches(1.5), Inches(3.9), Inches(4.15), fill=fill, line=stroke, weight=1.75)
    text(s, x + Inches(0.3), Inches(1.72), Inches(3.3), Inches(0.5), title, size=24, bold=True, color=stroke)
    text(s, x + Inches(0.3), Inches(2.25), Inches(3.3), Inches(0.4), folder, size=15, font=MONO, color=INK2)
    text(s, x + Inches(0.3), Inches(2.8), Inches(3.3), Inches(1.6), mods, size=13, font=MONO, after=4)
    text(s, x + Inches(0.3), Inches(4.45), Inches(3.3), Inches(1.1), rule, size=14, color=INK2, spacing=1.15)
box(s, Inches(0.6), Inches(5.85), Inches(12.1), Inches(0.95), fill=PAGE, line=None)
text(s, Inches(0.9), Inches(5.85), Inches(11.6), Inches(0.95),
     [[("Dependency rule:  ", {"bold": True}), ("Controller → Model · Controller → View · View → Model types (read-only)", {"font": MONO, "size": 14})],
      [("The Model depends on neither of the other two layers.", {"bold": True, "color": GREEN})]],
     size=15, anchor=MSO_ANCHOR.MIDDLE, after=2)
notes(s, """
The three layers are three folders, so you can see the architecture by opening the source tree.
The Model has ten service modules plus the entities and migrations, including the live rooms and the object store. The View is templates plus small
presentation structs that format dates and sizes. The Controller has one module per area of functionality,
which matches the lecture's "one controller for each functionality".
Our lint rules also forbid bypassing the transaction and migration helpers, so database access cannot leak
out of the Model by accident.
""")

# ---------- 6. One click through MVC ----------
s = new_slide("One click through MVC: pressing Build", 6,
              "The request finishes in milliseconds; the slow work runs in the Model's background executor")
steps = [
    ("1", CTRL, "Controller", "POST /projects/1/builds → builds::submit. Checks the session and membership; live rooms write pending edits back."),
    ("2", MODEL, "Model", "build::submit, one transaction: freeze the files as a revision, insert a build with status queued."),
    ("3", CTRL, "Controller", "Wakes the executor and redirects back to the workspace (303). The user keeps typing."),
    ("4", MODEL, "Model", "The executor claims the oldest queued build, runs Tectonic, stores the PDF, log and diagnostics."),
    ("5", VIEW, "View", "The page polls GET /builds/5/status; when finished it reloads and renders the PDF or the errors."),
]
for i, (n, kind, who, body) in enumerate(steps):
    y = Inches(1.75 + i * 0.98)
    chip(s, Inches(0.6), y + Inches(0.05), n, kind)
    text(s, Inches(1.25), y, Inches(1.6), Inches(0.5), who, size=17, bold=True, color=kind[0])
    text(s, Inches(2.85), y + Inches(0.02), Inches(6.3), Inches(0.9), body, size=15, spacing=1.15)
box(s, Inches(9.55), Inches(1.75), Inches(3.15), Inches(4.75), fill=PAGE, line=None)
text(s, Inches(9.8), Inches(1.95), Inches(2.7), Inches(0.4), "The MVC control flow", size=16, bold=True)
text(s, Inches(9.8), Inches(2.45), Inches(2.7), Inches(3.9),
     ["user acts on the interface", "→ controller handles the event", "→ model is updated",
      "→ view is generated from the model", "→ wait for the next interaction", "",
      "Steps 1 to 5 follow this cycle, except that the slow compile runs after the request has ended."],
     size=14, color=INK2, spacing=1.2, after=4)
notes(s, """
We trace the main demo scenario through the layers; the colours match the architecture slide.
Steps 1 and 3 are Controller, 2 and 4 are Model, 5 is View. The HTTP request ends at step 3.
Compiling takes seconds, so it runs in the Model's executor, a background task that reads the build table.
That table is also a durable FIFO queue: if the server restarts mid-build, running builds go back into it.
""")

# ---------- 7. Model rules ----------
s = new_slide("Inside the Model: rules that protect the document", 7)
# state machine
sx, sy = Inches(0.6), Inches(1.6)
text(s, sx, sy, Inches(6), Inches(0.4), "Build state machine (the build table is the queue)", size=16, bold=True)
states = [("queued", 0.6, 2.6), ("running", 2.75, 2.6), ("succeeded", 4.9, 2.1), ("failed", 4.9, 3.2)]
pos = {}
for name, x, y in states:
    fill, stroke = (GREEN_T, GREEN) if name == "succeeded" else ((RGBColor(0xFE, 0xF3, 0xF2), RED) if name == "failed" else (PAGE, INK2))
    b = box(s, Inches(x), Inches(y), Inches(1.7), Inches(0.62), fill=fill, line=stroke, weight=1.5)
    text(s, Inches(x), Inches(y), Inches(1.7), Inches(0.62), name, size=15, bold=True, font=MONO,
         align=PP_ALIGN.CENTER, anchor=MSO_ANCHOR.MIDDLE, color=stroke)
    pos[name] = (x, y)
arrow(s, Inches(2.3), Inches(2.91), Inches(2.75), Inches(2.91))
arrow(s, Inches(4.45), Inches(2.8), Inches(4.9), Inches(2.41))
arrow(s, Inches(4.45), Inches(3.03), Inches(4.9), Inches(3.51))
text(s, Inches(0.6), Inches(3.95), Inches(6), Inches(0.4),
     "A restart sends running builds back to queued, so no build is lost.", size=13, color=MUTED)
rules = [
    ("Live merging", "Each open file has one CRDT document on the server. Edits typed at the same time merge without loss."),
    ("Immutable revisions", "A build freezes the files. Restoring an old revision adds a new one, so history is never rewritten."),
    ("Readable diagnostics", "The compiler log is parsed into file, line, message and a hint. A missing package points at its \\usepackage line."),
]
y = 4.45
for head, body in rules:
    text(s, Inches(0.6), Inches(y), Inches(6.3), Inches(0.8),
         [[(head + ". ", {"bold": True, "color": GREEN}), (body, {})]], size=14, spacing=1.1)
    y += 0.8
picture(s, "live-alice.png", Inches(7.25), Inches(1.55), w=Inches(5.45), crop=(0.161, 0.054, 0.44, 0.47))
text(s, Inches(7.25), Inches(6.45), Inches(5.45), Inches(0.4),
     "Alice's editor while Bob types: his comment and his cursor arrive as he writes.", size=12, color=MUTED)
notes(s, """
All of these rules live in the Model, which keeps the Controller thin.
On the left is the build state machine. The build table is also the queue, so status and queued time are the queue state.
The other three rules cover the problems from slide 2: the live room merges what two people type at once,
a restore adds a revision instead of rewriting one, and the parsed log names the file and line.
""")

# ---------- 8. Diagnostics ----------
s = new_slide("Errors a writer can act on", 8, "Model parses the log; View pins each error to its file and line")
picture(s, "workspace-failed.png", Inches(0.6), Inches(1.6), w=Inches(6.9), crop=(0.555, 0.056, 0.0, 0.64))
picture(s, "build-detail.png", Inches(7.8), Inches(1.6), w=Inches(4.9), crop=(0.11, 0.06, 0.11, 0.22))
text(s, Inches(0.6), Inches(4.75), Inches(6.9), Inches(0.4),
     "Failed build: the error links to main.tex line 3; the last good PDF stays visible.", size=12, color=MUTED)
text(s, Inches(7.8), Inches(4.75), Inches(4.9), Inches(0.4),
     "Build page: traces to its revision, author and output files.", size=12, color=MUTED)
how = [(MODEL, "Model", "The LaTeX toolchain parses the compiler log into file, line, message and hint rows."),
       (CTRL, "Controller", "loads the build detail for a member of the project; anyone else gets \"not found\"."),
       (VIEW, "View", "links every row to /projects/1?file=…&line=3, which opens the editor at that line.")]
for i, (kind, who, what) in enumerate(how):
    x = Inches(0.6 + i * 4.1)
    box(s, x, Inches(5.35), Inches(3.9), Inches(1.35), fill=kind[1], line=kind[0], weight=1.25)
    text(s, x + Inches(0.2), Inches(5.47), Inches(3.5), Inches(1.15), [[(who, {"bold": True, "color": kind[0]})], what],
         size=13, spacing=1.1, after=2)
notes(s, """
Here a teammate misspelled booktabs. The panel names the file and line, the error and a fix, and clicking it
jumps the editor to that line. The preview keeps the last successful PDF and labels it as older.
From the build page you can follow the chain from diagnostic and artifact to build, frozen revision and project.
""")

# ---------- 9. Collaboration ----------
s = new_slide("Collaboration: accounts, roles and invitations", 9)
picture(s, "share-dialog.png", Inches(0.6), Inches(1.5), w=Inches(6.1), crop=(0.262, 0.31, 0.262, 0.31))
picture(s, "dashboard.png", Inches(0.6), Inches(4.45), w=Inches(6.1), crop=(0.125, 0.17, 0.125, 0.69))
pts = [
    ("Sign in", "Passwords stored only as Argon2id hashes; session token in an HttpOnly, SameSite=Lax cookie, only its SHA-256 in the database."),
    ("Two roles per project", "The owner invites, removes and deletes; editors edit, build, snapshot and restore."),
    ("Invitations", "Owner invites by username; the invitee accepts or declines on the project list."),
    ("Privacy", "To a non-member, a project and its builds answer \"not found\", so nobody learns that it exists."),
    ("Attribution", "Revisions record their author and builds their requester."),
]
y = 1.5
for head, body in pts:
    text(s, Inches(7.1), Inches(y), Inches(5.6), Inches(1.0),
         [[(head + ". ", {"bold": True, "color": GREEN}), (body, {})]], size=14, spacing=1.15)
    y += 0.98
box(s, Inches(7.1), Inches(6.35), Inches(5.6), Inches(0.5), fill=PAGE, line=None)
text(s, Inches(7.3), Inches(6.35), Inches(5.3), Inches(0.5),
     [[("In MVC terms: ", {"bold": True}), ("new Model modules account, membership; new controllers accounts, sharing.", {})]],
     size=12, anchor=MSO_ANCHOR.MIDDLE)
notes(s, """
Two new Model modules hold the account and membership rules, two new controllers expose them, and the
views gained a Share dialog and an invitations list. The build and revision code did not change: the Controller
asks the membership Model for access before it touches any project data.
""")

# ---------- 10. Real-time co-editing ----------
s = new_slide("Real-time co-editing: the Model pushes to every View", 10,
              "One live room per open file; the browser editor and the room speak the Yjs sync protocol")
flow = [
    ("1", VIEW, "View", "Alice types. The CodeMirror editor turns the keystroke into a small CRDT update and sends it on the WebSocket."),
    ("2", CTRL, "Controller", "live::socket checked session, membership and origin before the upgrade; now it only relays bytes."),
    ("3", MODEL, "Model", "The file's room merges the update into its document; concurrent edits from Bob merge the same way."),
    ("4", MODEL, "Model", "The room pushes the update to every other connection, so Bob's View changes without a request."),
    ("5", MODEL, "Model", "0.8 s after the last edit the room writes the text back: a new object, then a version check and the row."),
]
for i, (n, kind, who, body) in enumerate(flow):
    y = Inches(1.65 + i * 0.98)
    chip(s, Inches(0.6), y + Inches(0.05), n, kind)
    text(s, Inches(1.25), y, Inches(1.5), Inches(0.5), who, size=16, bold=True, color=kind[0])
    text(s, Inches(2.7), y + Inches(0.02), Inches(4.75), Inches(0.92), body, size=13, spacing=1.12)
picture(s, "live-bob.png", Inches(7.75), Inches(1.6), w=Inches(4.95), crop=(0.161, 0.054, 0.44, 0.47))
text(s, Inches(7.75), Inches(6.3), Inches(4.95), Inches(0.6),
     "Bob's window: Alice's edit and her cursor, the two avatars, and \"Live · saved automatically\".", size=12, color=MUTED)
notes(s, """
This is the classic MVC change notification, which a request-response web app normally cannot do.
The editor in the browser is a View. It sends each local edit on a WebSocket. The live controller has already
checked the session, membership and origin, so it just passes bytes to the Model.
The Model's room for this file merges the edit into a CRDT document and pushes it to every other open editor.
Shortly after the typing stops, the room writes the text back as a new object and updates the row with a version
check. If a restore changed the file first, the stored text wins and every editor switches to it.
""")

# ---------- 11. Data model ----------
s = new_slide("Data model: 11 tables and a content store", 11,
              "Metadata in the database; file contents are immutable objects named by their SHA-256")
groups = [
    ("Content", ["project", "project_file"], 0.6, 1.75, PAGE, INK2),
    ("History", ["revision", "revision_file"], 3.65, 1.75, GREEN_T, GREEN),
    ("Builds", ["build", "artifact", "diagnostic"], 6.7, 1.75, BLUE_T, BLUE),
    ("People", ["account", "session", "project_member", "invitation"], 9.75, 1.75, AMBER_T, AMBER),
]
for title, tables, x, y, fill, stroke in groups:
    h = 0.75 + 0.58 * len(tables)
    box(s, Inches(x), Inches(y), Inches(2.85), Inches(h), fill=fill, line=stroke, weight=1.25)
    text(s, Inches(x + 0.25), Inches(y + 0.15), Inches(2.4), Inches(0.4), title, size=16, bold=True, color=stroke)
    for j, t in enumerate(tables):
        box(s, Inches(x + 0.25), Inches(y + 0.65 + 0.58 * j), Inches(2.35), Inches(0.46), fill=WHITE, line=LINE)
        text(s, Inches(x + 0.25), Inches(y + 0.65 + 0.58 * j), Inches(2.35), Inches(0.46), t, size=13, font=MONO,
             align=PP_ALIGN.CENTER, anchor=MSO_ANCHOR.MIDDLE)
text(s, Inches(0.6), Inches(5.0), Inches(12), Inches(0.4), "Traceability chain", size=16, bold=True)
chain = ["artifact / diagnostic", "build", "revision", "project"]
x = 0.6
for i, c in enumerate(chain):
    w = 2.6 if i == 0 else 1.7
    box(s, Inches(x), Inches(5.5), Inches(w), Inches(0.55), fill=PAGE, line=LINE)
    text(s, Inches(x), Inches(5.5), Inches(w), Inches(0.55), c, size=14, font=MONO, align=PP_ALIGN.CENTER,
         anchor=MSO_ANCHOR.MIDDLE)
    if i < len(chain) - 1:
        arrow(s, Inches(x + w), Inches(5.77), Inches(x + w + 0.5), Inches(5.77))
    x += w + 0.5
text(s, Inches(0.6), Inches(3.75), Inches(5.9), Inches(1.0),
     ["project_member resolves the many-to-many between account and project.",
      "File rows store a content hash, so unchanged files share one object across revisions."],
     size=13, color=INK2, spacing=1.15, after=6)
notes(s, """
The whole persistent state is one database with eleven tables in four groups. Content is the working copy,
History holds immutable snapshots, Builds holds the queue and its results, People holds accounts, sessions,
memberships and pending invitations. Every PDF or error can be traced back to the exact frozen sources that produced it.
""")

# ---------- 11. One Model, many Views ----------
s = new_slide("One Model, many Views", 12,
              "The same build row is presented four ways; the whole interface was redesigned by changing src/view only")
picture(s, "build-history.png", Inches(0.6), Inches(1.65), w=Inches(6.0), crop=(0.262, 0.335, 0.262, 0.335))
picture(s, "history.png", Inches(6.9), Inches(1.65), w=Inches(5.8), crop=(0.11, 0.06, 0.11, 0.46))
views = [("Workspace panel", "status, timing, PDF or errors"), ("Build page", "facts, diagnostics, outputs"),
         ("Project list", "last-build badge"), ("JSON status", "what the polling script reads")]
for i, (h, b) in enumerate(views):
    x = Inches(0.6 + i * 3.05)
    box(s, x, Inches(5.25), Inches(2.85), Inches(1.05), fill=BLUE_T, line=BLUE, weight=1.0)
    text(s, x + Inches(0.2), Inches(5.35), Inches(2.5), Inches(0.9), [[(h, {"bold": True, "color": BLUE})], b],
         size=13, spacing=1.1, after=2)
notes(s, """
We used this MVC benefit directly. One build record in the Model appears in four Views: the workspace panel,
the build page, the badge on the project list, and the JSON status the browser polls.
When we replaced the whole visual design, only files under src/view changed; the Model and Controller stayed the same.
""")

# ---------- 12. Adapting MVC to the web ----------
s = new_slide("Where classic MVC needs adapting on the web", 13)
items = [
    ("Change notification needs a channel", "Plain HTTP cannot call a page back. Edits travel over a WebSocket, so the Model pushes them to every open editor; build status is still polled.",
     VIEW),
    ("Some interaction logic runs in the browser", "editor.js and app.js send edits, show the connection state and poll builds: View-side code that looks like a controller. Merging and the queue stay in the Model.",
     CTRL),
    ("Long work cannot run inside a request", "Compilation is handed to a background executor that belongs to the Model, so requests stay fast and builds survive restarts.",
     MODEL),
]
for i, (head, body, kind) in enumerate(items):
    y = Inches(1.6 + i * 1.7)
    stroke, fill = kind
    label = {GREEN: "Model", BLUE: "View", AMBER: "Controller"}[stroke]
    box(s, Inches(0.6), y + Inches(0.05), Inches(1.45), Inches(0.42), fill=fill, line=stroke, weight=1.25)
    text(s, Inches(0.6), y + Inches(0.05), Inches(1.45), Inches(0.42), label, size=13, bold=True, color=stroke,
         align=PP_ALIGN.CENTER, anchor=MSO_ANCHOR.MIDDLE)
    text(s, Inches(2.3), y + Inches(0.03), Inches(10.4), Inches(0.5), head, size=20, bold=True)
    text(s, Inches(2.3), y + Inches(0.6), Inches(10.4), Inches(0.8), body, size=15, color=INK2, spacing=1.15)
notes(s, """
The lecture mentions that the line between View and Controller is not always clear. For us that line is the browser code: the editor bundle and app.js.
We kept every rule on the server, so the browser code only displays data and sends requests.
""")

# ---------- 13b. Self-hosted and hackable ----------
s = new_slide("Self-hosted and hackable", 14, "Your documents stay on your machine, and the code is small enough to change")
cols = [
    ("Runs on your own machine", MODEL, [
        ("One process, one data directory", "SQLite by default; the self-hosted Overleaf edition needs Docker, MongoDB, Redis and a large TeX Live installation"),
        ("Backup is a copy", "the data directory plus the database; file contents are plain files named by SHA-256"),
        ("Works offline", "Tectonic downloads only the packages a document uses and caches them"),
    ]),
    ("Easy to change", VIEW, [
        ("About 8,500 lines of Rust", "three MVC folders, so every change has an obvious place"),
        ("The format is a detail", "queue, revisions, live editing, sharing and storage do not know it is LaTeX"),
        ("One Toolchain interface", "file types, compiler command and log parser; the main file's extension picks it, so Typst is one more toolchain"),
    ]),
]
for c, (head, kind, rows) in enumerate(cols):
    stroke, fill = kind
    x = Inches(0.6 + c * 6.25)
    box(s, x, Inches(1.6), Inches(5.95), Inches(0.55), fill=fill, line=stroke, weight=1.25)
    text(s, x + Inches(0.25), Inches(1.6), Inches(5.5), Inches(0.55), head, size=18, bold=True, color=stroke,
         anchor=MSO_ANCHOR.MIDDLE)
    for r, (h, b) in enumerate(rows):
        y = Inches(2.45 + r * 1.4)
        text(s, x + Inches(0.25), y, Inches(5.5), Inches(1.3), [[(h, {"bold": True})], b],
             size=15, color=INK2, spacing=1.15, after=3)
notes(s, """
Two more reasons we built this ourselves. First, the documents stay with the team. Hosted editors keep them on someone
else's server, and the self-hosted edition of Overleaf needs Docker, MongoDB, Redis and a large TeX Live installation.
Scriptorium is one process and one data directory; backing it up means copying a folder, and builds work offline once
the packages are cached.
Second, it is hackable. The server is about eight and a half thousand lines of Rust in three MVC folders. Nothing in the
queue, the history, live editing or sharing knows that the documents are LaTeX; the format-specific code sits in the
Model, behind one Toolchain interface: file types, the starter project, the compiler command and the log parser.
The main document's extension picks the toolchain, so adding Typst means adding one toolchain, not a new system.
""")

# ---------- 13. Quality ----------
s = new_slide("How we know it works", 15)
rows = [
    ("50 automated tests", "33 unit and 17 integration tests, passing on SQLite, PostgreSQL and MySQL, with the real Tectonic compiler and real HTTP and WebSocket connections"),
    ("What they cover", "live rooms merging concurrent edits, restart without duplicated text, object garbage collection, foreign keys that keep authors, revisions and restore, the build queue, sign-in, invitations"),
    ("Static checks", "strict lints, including rules that forbid bypassing transactions, migrations or the injected clock"),
    ("Dependency audit", "licences, security advisories and sources of every third-party crate, checked with cargo-deny"),
    ("Security", "Argon2id passwords, hashed session tokens, uniform login error, not-found for non-members, WebSocket origin check, compiler in untrusted mode with limits"),
]
y = 1.55
for head, body in rows:
    box(s, Inches(0.6), Inches(y), Inches(12.1), Inches(0.92), fill=PAGE if rows.index((head, body)) % 2 == 0 else WHITE, line=None)
    text(s, Inches(0.85), Inches(y), Inches(3.2), Inches(0.92), head, size=17, bold=True, anchor=MSO_ANCHOR.MIDDLE)
    text(s, Inches(4.2), Inches(y), Inches(8.3), Inches(0.92), body, size=14, color=INK2, anchor=MSO_ANCHOR.MIDDLE, spacing=1.1)
    y += 1.0
notes(s, """
The integration tests run the real compiler against a real database file, so the main demo path is tested end to end.
Sessions are tested with an injected manual clock, which is only possible because time is a dependency of the Model.
""")

# ---------- 14. Team ----------
s = new_slide("Group 1: ownership follows the MVC layers", 16)
team = [
    ("A", "Member A", MODEL, "Project, file and live editing model", "rooms, write-back, main document, controllers"),
    ("B", "Member B", MODEL, "Build executor and diagnostics", "Tectonic, limits, log parsing, artifacts"),
    ("C", "Member C", MODEL, "Revisions, object store, migrations", "schema, object store, restore, clean-up"),
    ("D", "Member D", VIEW, "Templates and the browser editor", "CodeMirror bundle, dialogs, presence, polling"),
    ("E", "Member E", (INK2, PAGE), "Integration tests and deployment", "end-to-end tests, configuration, demo"),
]
for i, (letter, who, kind, owns, detail) in enumerate(team):
    y = Inches(1.55 + i * 1.0)
    chip(s, Inches(0.6), y + Inches(0.18), letter, kind, w=Inches(0.5))
    text(s, Inches(1.35), y + Inches(0.08), Inches(2.2), Inches(0.7), who, size=17, bold=True, anchor=MSO_ANCHOR.MIDDLE)
    text(s, Inches(3.4), y + Inches(0.08), Inches(4.6), Inches(0.7), owns, size=16, anchor=MSO_ANCHOR.MIDDLE)
    text(s, Inches(8.1), y + Inches(0.08), Inches(4.6), Inches(0.7), detail, size=14, color=MUTED, anchor=MSO_ANCHOR.MIDDLE)
notes(s, """
Presenters go in sequence, Member A through Member E, one continuous block each; see speech.md for the
per-slide split. Questions about accounts and sharing are answered by whoever built those modules.
""")

# ---------- 15. Demo ----------
s = new_slide("Live demo", 17, "Two browser windows: Alice (owner) and Bob (editor)")
demo = [
    ("Alice", "creates a project, presses Build: the request returns at once, the PDF appears when the build finishes."),
    ("Alice", "invites the username bob; Bob accepts the invitation on his project list."),
    ("Bob", "edits introduction.tex and builds. History now shows a revision by Bob."),
    ("Both", "type in main.tex at the same time: each sees the other's text and cursor at once."),
    ("Alice", "misspells a package: the error points at main.tex line 3, the last good PDF stays."),
    ("Alice", "restores an earlier revision: a new revision is added, history is not rewritten."),
]
for i, (who, what) in enumerate(demo):
    y = Inches(1.65 + i * 0.83)
    chip(s, Inches(0.6), y, str(i + 1), MODEL if who == "Alice" else (VIEW if who == "Bob" else CTRL))
    text(s, Inches(1.25), y + Inches(0.02), Inches(11.4), Inches(0.75),
         [[(who + "  ", {"bold": True}), (what, {})]], size=17, spacing=1.1)
notes(s, """
Run the release build with a fresh data directory: SCRIPTORIUM__STORAGE__DATA_DIR=demo-data cargo run --release.
Use one normal and one private window so the two accounts have separate cookies.
If the network is unreliable, warm the TeX cache beforehand and set only_cached = true under [compiler] in config.toml.
""")

# ---------- 16. Summary ----------
s = prs.slides.add_slide(BLANK)
s.background.fill.solid()
s.background.fill.fore_color.rgb = BAR
text(s, Inches(0.8), Inches(0.9), Inches(11.7), Inches(0.9), "Summary", size=40, bold=True, color=WHITE)
summ = [
    ("Architecture", "Scriptorium is an MVC monolith: Model in src/model, View in src/view, Controller in src/controller."),
    ("Why MVC fits", "The rules live in the Model, so the full redesign of the interface changed only src/view."),
    ("What it delivers", "Real-time co-editing, background builds, readable errors, immutable history and invitations."),
    ("Why it is ours", "Self-hosted with local data, and small enough for any of us to change."),
]
for i, (h, b) in enumerate(summ):
    y = Inches(1.95 + i * 1.0)
    text(s, Inches(0.8), y, Inches(2.6), Inches(1.0), h, size=20, bold=True, color=RGBColor(0x5F, 0xC7, 0x8A))
    text(s, Inches(3.4), y, Inches(9.2), Inches(1.0), b, size=20, color=WHITE, spacing=1.15)
text(s, Inches(0.8), Inches(6.0), Inches(11.7), Inches(0.8), "Thank you. Questions?", size=28, bold=True, color=WHITE)
notes(s, """
Scriptorium is built on MVC, and the folder structure shows it. Each feature we added went into one of the
three layers. Thank you; we are happy to take questions.
""")

# Speaker notes come from speech.md, the presentation script: "## Slide N: title (speaker, time)"
# sections, so presenter view and the script never disagree. A slide without a section keeps the
# note written above.
def script_notes(path):
    import re
    sections = {}
    current = None
    for line in path.read_text(encoding="utf-8").splitlines():
        heading = re.match(r"## Slide (\d+): .*\((.+)\)\s*$", line)
        if heading:
            current = int(heading.group(1))
            sections[current] = [f"[{heading.group(2)}]"]
        elif line.startswith("## ") or line.strip() == "---":
            current = None
        elif current is not None:
            sections[current].append(line.replace("**", "").replace("`", ""))
    return {n: "\n".join(lines).strip() for n, lines in sections.items()}


for number, body in script_notes(HERE / "speech.md").items():
    if 1 <= number <= len(prs.slides):
        notes(prs.slides[number - 1], body)

out = HERE / "scriptorium_presentation.pptx"
prs.save(out)
print(out)
