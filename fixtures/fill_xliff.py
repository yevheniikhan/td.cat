"""Fill XLIFF 2.0 targets from a reference TSV (source<TAB>target) — simulates a CAT tool.

    python fixtures/fill_xliff.py in.xlf out.xlf fixtures/uk_reference.tsv
"""
import re, sys
src, dst, tsv = sys.argv[1:4]
ref = dict(l.rstrip("\n").split("\t", 1) for l in open(tsv, encoding="utf-8") if "\t" in l)
xml = open(src, encoding="utf-8").read()
def fill(m):
    head, source = m.group(1), m.group(2)
    tgt = ref.get(source.replace("&amp;", "&"))
    if tgt is None:
        return m.group(0)
    head = head.replace('state="initial"', 'state="translated"')
    return f"{head}<source>{source}</source>\n    <target>{tgt}</target>"
xml = re.sub(r'(<segment id="[^"]+" state="[^"]+">\s*)<source>(.*?)</source>', fill, xml)
open(dst, "w", encoding="utf-8").write(xml)
