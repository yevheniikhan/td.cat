"""Generate td.cat test fixtures (python-docx, python-pptx, reportlab).

    python fixtures/make_fixtures.py

Creates forestry_report.docx, forest_slides.pptx and forest_brochure.pdf in fixtures/.
"""
import pathlib

from docx import Document
from docx.enum.text import WD_ALIGN_PARAGRAPH
from docx.shared import Pt, RGBColor
from pptx import Presentation
from pptx.util import Inches, Pt as PPt
from reportlab.lib.colors import HexColor
from reportlab.lib.pagesizes import A4
from reportlab.pdfgen import canvas

OUT = pathlib.Path(__file__).parent


def make_docx():
    d = Document()
    sec = d.sections[0]
    sec.header.paragraphs[0].text = "FSC Ukraine · Annual Forest Report 2026"
    sec.footer.paragraphs[0].text = "Confidential draft"
    d.add_heading("Forest cover change in Kyiv region", level=1)
    p = d.add_paragraph("We computed ")
    r = p.add_run("NDVI")
    r.bold = True
    p.add_run(" from Sentinel-2 imagery for all forest districts. ")
    r = p.add_run("Pinus sylvestris")
    r.italic = True
    p.add_run(" stands dominate the region, covering 61.5% of the forested area. "
              "Overall accuracy reached 91.4% in 2026 [3, 4].")
    d.add_paragraph("He said \"it's the best season since 2019\".")
    d.add_heading("Methods", level=2)
    for item in ["Field plots were measured in May.", "Canopy cover was estimated from orthophotos.",
                 "Results were checked against the national forest inventory."]:
        d.add_paragraph(item, style="List Bullet")
    t = d.add_table(rows=3, cols=3)
    t.style = "Table Grid"
    for i, row in enumerate([("Species", "Area, ha", "Share"), ("Scots pine", "12 450", "61.5%"), ("Pedunculate oak", "4 120", "20.3%")]):
        for j, v in enumerate(row):
            t.cell(i, j).text = v
    p = d.add_paragraph()
    p.alignment = WD_ALIGN_PARAGRAPH.CENTER
    r = p.add_run("Figure 1. Forest districts of the region.")
    r.font.size = Pt(9)
    r.font.color.rgb = RGBColor(0x55, 0x55, 0x55)
    d.add_paragraph("See https://ua.fsc.org for the full certification register.")
    d.save(OUT / "forestry_report.docx")


def make_pptx():
    prs = Presentation()
    s = prs.slides.add_slide(prs.slide_layouts[0])
    s.shapes.title.text = "Sustainable forests of Ukraine"
    s.placeholders[1].text = "FSC certification in 2026"
    s = prs.slides.add_slide(prs.slide_layouts[1])
    s.shapes.title.text = "Key results"
    body = s.placeholders[1].text_frame
    body.text = "Certified area grew by 12% in one year."
    for line in ["Forest Districts improved stakeholder engagement.", "High conservation values were mapped."]:
        para = body.add_paragraph()
        para.text = line
        para.level = 1
    run = body.add_paragraph().add_run()
    run.text = "Source: FSC Ukraine"
    run.font.italic = True
    s.notes_slide.notes_text_frame.text = "Mention the round table on EUDR."
    tb = s.shapes.add_textbox(Inches(6), Inches(6.5), Inches(3), Inches(0.5))
    tb.text_frame.text = "Draft for discussion"
    tb.text_frame.paragraphs[0].runs[0].font.size = PPt(12)
    prs.save(OUT / "forest_slides.pptx")


def make_pdf():
    c = canvas.Canvas(str(OUT / "forest_brochure.pdf"), pagesize=A4)
    w, h = A4
    texts = {
        0: ["Forests and people",
            ["Responsible forest management keeps forests healthy",
             "for future generations. Certified forest districts",
             "protect rare species and respect the rights of",
             "local communities."],
            ["Sentinel-2 imagery helps to detect clear-cuts",
             "within days. Overall accuracy reached 91.4%."]],
        1: ["What certification means",
            ["Certification is voluntary. Independent auditors",
             "check every forest management unit once a year."],
            ["Consumers can trust products with the label."]],
    }
    for pno in range(2):
        title, left, right = texts[pno]
        c.setFont("Helvetica", 9)
        c.setFillColor(HexColor("#555555"))
        c.drawString(56, h - 40, "Annual Forest Report")
        c.setFillColor(HexColor("#166534"))
        c.rect(56, h - 70, w - 112, 3, stroke=0, fill=1)
        c.setFont("Helvetica-Bold", 18)
        c.drawString(56, h - 110, title)
        c.setFillColor(HexColor("#000000"))
        c.setFont("Helvetica", 10.5)
        for i, line in enumerate(left):
            c.drawString(56, h - 150 - i * 13.5, line)
        c.setFillColor(HexColor("#1f4e79"))
        for i, line in enumerate(right):
            c.drawString(320, h - 150 - i * 13.5, line)
        c.setFillColor(HexColor("#dfeee4"))
        c.rect(56, h - 420, w - 112, 160, stroke=0, fill=1)
        c.setFillColor(HexColor("#166534"))
        c.setFont("Helvetica-Bold", 12)
        c.drawString(70, h - 290, "Figure: certified area, thousand ha")
        for i, v in enumerate([120, 160, 210, 260]):
            c.rect(90 + i * 110, h - 410, 60, v * 0.4, stroke=0, fill=1)
        c.setFillColor(HexColor("#555555"))
        c.setFont("Helvetica", 9)
        c.drawString(w / 2 - 3, 30, str(pno + 1))
        c.showPage()
    c.save()


if __name__ == "__main__":
    make_docx()
    make_pptx()
    make_pdf()
    print("fixtures written to", OUT)
