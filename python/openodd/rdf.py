"""An ODD as RDF: ``openodd-ttl`` writes one in Turtle.

The ODD's modules, their conditions and its attributes, in openodd's
vocabulary (:data:`NAMESPACE`; the vocabulary itself is :data:`VOCABULARY`),
so a reasoner or a SPARQL query can read them next to other ontologies -- a
scenario ontology that asks which of its values an ODD allows, say. See
``docs/rdf.md``.

    openodd-ttl my.binding.yaml --backend my_app.odd:BACKEND -o my.ttl
    openodd-ttl --git https://github.com/tier4/taxonomy <commit> taxonomy_openodd.yaml \\
        odd.yaml --referenced-only
    openodd-ttl --vocabulary
"""

from __future__ import annotations

import argparse
import importlib
import sys
from pathlib import Path
from typing import Any, Optional, Sequence

from . import _core
from .backend import Backend, import_callable
from .loader import GitSource, load_odd_file, load_openodd
from .model import OddDefinition

__all__ = ["NAMESPACE", "VOCABULARY", "main", "to_turtle"]

#: The namespace of openodd's ODD vocabulary.
NAMESPACE: str = _core.RDF_NAMESPACE
#: The vocabulary (classes and properties) in Turtle.
VOCABULARY: str = _core.RDF_VOCABULARY


def to_turtle(odd: OddDefinition, *, base: Optional[str] = None, referenced_only: bool = False) -> str:
    """*odd* as Turtle (:meth:`OddDefinition.to_turtle`)."""
    return odd.to_turtle(base=base, referenced_only=referenced_only)


def _backend(spec: Optional[str]) -> Optional[Backend]:
    """The backend *spec* (``package.module:name``) names: a Backend, or a
    callable returning one."""
    if spec is None:
        return None
    module_name, _, attr = spec.partition(":")
    found: Any = getattr(importlib.import_module(module_name), attr) if attr else None
    if not isinstance(found, Backend):
        found = import_callable(spec)()
    if not isinstance(found, Backend):
        raise ValueError(f"{spec!r} names no openodd.Backend")
    return found


def _load(args: argparse.Namespace) -> OddDefinition:
    backend = _backend(args.backend)
    gits = [GitSource(url, rev, path) for url, rev, path in args.git or ()]
    if len(args.sources) == 1 and not gits and args.name is None:
        # A binding file, or an OpenODD document on its own.
        return load_odd_file(args.sources[0], backend=backend)
    sources: list[Any] = [*gits, *args.sources]
    return load_openodd(*sources, name=args.name, backend=backend)


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        prog="openodd-ttl",
        description="Write an ODD as RDF (Turtle), in openodd's vocabulary.",
    )
    parser.add_argument(
        "sources",
        nargs="*",
        type=Path,
        help="the ODD: a binding file, or OpenODD YAML files read together",
    )
    parser.add_argument(
        "--git",
        nargs=3,
        action="append",
        metavar=("URL", "REV", "PATH"),
        help="also read PATH from the git repository URL at REV (a taxonomy the ODD imports)",
    )
    parser.add_argument("--name", help="the ODD's name (default: the first file's stem)")
    parser.add_argument(
        "--backend",
        metavar="MODULE:NAME",
        help="the backend whose probes a binding file names (an openodd.Backend, or a callable returning one)",
    )
    parser.add_argument("--base", help="the IRI the ODD's IRIs start with (default: urn:openodd:<name>:)")
    parser.add_argument(
        "--referenced-only",
        action="store_true",
        help="only the attributes the ODD's conditions test, not every concept of its taxonomy",
    )
    parser.add_argument("--vocabulary", action="store_true", help="write the vocabulary instead of an ODD")
    parser.add_argument("-o", "--output", type=Path, help="where to write it (default: stdout)")
    args = parser.parse_args(argv)

    if args.vocabulary:
        if args.sources or args.git:
            parser.error("--vocabulary takes no ODD")
        text = VOCABULARY
    else:
        if not args.sources:
            parser.error("no ODD given")
        try:
            odd = _load(args)
        except (ValueError, ImportError) as exc:  # OpenOddError, a backend that is not one
            print(f"openodd-ttl: {exc}", file=sys.stderr)
            if "unknown probe" in str(exc) and args.backend is None:
                print("openodd-ttl: a binding file names its backend's probes: give it with --backend", file=sys.stderr)
            return 1
        text = odd.to_turtle(base=args.base, referenced_only=args.referenced_only)
    if args.output:
        args.output.write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
