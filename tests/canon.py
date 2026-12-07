"""Canonical dump of PyYAML results; the Rust twin is tests/support/mod.rs.

Needs PyYAML (``pip install pyyaml``); only used to (re)generate tests/golden.txt and to fuzz
against it, never by ``cargo test``.
"""
import datetime
import json
import struct

import yaml


def _construct_permissive(loader, tag_suffix, node):
    if isinstance(node, yaml.ScalarNode):
        return loader.construct_scalar(node)
    if isinstance(node, yaml.SequenceNode):
        return loader.construct_sequence(node)
    if isinstance(node, yaml.MappingNode):
        return loader.construct_mapping(node)
    return None


class Permissive(yaml.SafeLoader):
    pass


Permissive.add_multi_constructor("!", _construct_permissive)


def jstr(s):
    return json.dumps(s, ensure_ascii=True)


def value(v):
    if v is None:
        return "null"
    if v is True:
        return "true"
    if v is False:
        return "false"
    if isinstance(v, int):
        return "i:%d" % v
    if isinstance(v, float):
        if v != v:
            return "f:nan"
        return "f:" + struct.pack(">d", v).hex()
    if isinstance(v, str):
        return "s:" + jstr(v)
    if isinstance(v, bytes):
        return "b:" + v.hex()
    if isinstance(v, datetime.datetime):
        return "t:" + v.isoformat()
    if isinstance(v, datetime.date):
        return "t:" + v.isoformat()
    if isinstance(v, (list, tuple)):
        return "[" + ", ".join(value(x) for x in v) + "]"
    if isinstance(v, dict):
        return "{" + ", ".join("%s => %s" % (value(k), value(x)) for k, x in v.items()) + "}"
    if isinstance(v, set):
        return "set{" + ", ".join(sorted(value(x) for x in v)) + "}"
    raise TypeError(type(v))


def marks(n):
    s, e = n.start_mark, n.end_mark
    return "%d:%d:%d-%d:%d:%d" % (s.line, s.column, s.index, e.line, e.column, e.index)


def node(n, depth, out):
    pad = "  " * depth
    if isinstance(n, yaml.ScalarNode):
        out.append("%sS %s %s %s %s" % (pad, n.tag, n.style or "-", marks(n), jstr(n.value)))
    elif isinstance(n, yaml.SequenceNode):
        out.append("%sQ %s %s %s" % (pad, n.tag, "F" if n.flow_style else "B", marks(n)))
        for i in n.value:
            node(i, depth + 1, out)
    else:
        out.append("%sM %s %s %s" % (pad, n.tag, "F" if n.flow_style else "B", marks(n)))
        for k, v in n.value:
            node(k, depth + 1, out)
            node(v, depth + 1, out)


def canon_all(text):
    o = ["NODES"]
    try:
        docs = list(yaml.compose_all(text, Loader=yaml.SafeLoader))
        for d in docs:
            node(d, 0, o)
            o.append("---")
    except Exception:
        o.append("ERROR")
    for title, loader in (("VALUES", yaml.SafeLoader), ("PERMISSIVE", Permissive)):
        o.append(title)
        try:
            o.extend(value(v) for v in list(yaml.load_all(text, Loader=loader)))
        except Exception:
            o.append("ERROR")
    return "\n".join(o) + "\n"
