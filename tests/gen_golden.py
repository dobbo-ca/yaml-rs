"""Regenerate tests/golden.txt with PyYAML (``pip install pyyaml``).

    UPSTREAM_TESTS=/path/to/graphifyy-0.9.126/tests python tests/gen_golden.py

golden.txt: one line per case, ``name TAB json(yaml) TAB json(canonical dump)``. The canonical
dump is PyYAML's view (nodes with marks, values, permissive values); ``tests/golden.rs`` checks
the Rust output is identical.
"""
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, here)
import canon  # noqa: E402
import corpus  # noqa: E402

if os.environ.get("UPSTREAM_TESTS"):
    corpus.harvest(os.environ["UPSTREAM_TESTS"])

with open(os.path.join(here, "golden.txt"), "w") as out:
    for name, text in corpus.CASES:
        out.write("%s\t%s\t%s\n" % (name, json.dumps(text), json.dumps(canon.canon_all(text))))
print(len(corpus.CASES), "cases")
