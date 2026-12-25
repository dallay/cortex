"""Inventario estático del SDK TypeScript de la referencia fijada.

Lee solo objetos Git del commit fijado y analiza el texto con un escáner de
llaves y paréntesis: no instala, importa ni ejecuta código de la referencia.
Recorre los puntos de entrada de `package.json` (`exports`) y sigue las
reexportaciones hasta la declaración, que es la que da id y `source_ref`.
"""

from dataclasses import dataclass, field
import json
import posixpath
import re
import subprocess


COLUMNS = ("id", "capability", "source_ref", "reference_mode", "parity_level",
           "muninn_location", "test_id", "status", "gap_reason")
DEFAULT_GAP = "Inventario estático; faltan contrato ejecutado e implementación Muninn"
TYPE_KINDS = {"interface", "type", "enum"}
SOURCE_SUFFIXES = (".ts", ".tsx")
EXCLUDED = re.compile(r"(^|/)(node_modules|examples|__tests__|dist)/|\.(test|spec)\.tsx?$|\.d\.ts$")
IDENTIFIER = r"[A-Za-z_$][\w$]*"
DECLARATION = re.compile(
    rf"(export\s+)?(?:declare\s+)?(?:default\s+)?(?:abstract\s+)?(?:async\s+)?"
    rf"(function\*?|class|interface|type|enum|const|let|var|namespace)\s+({IDENTIFIER})")
SPEC = r"""(?P<spec>"[^"\n]*"|'[^'\n]*')"""
EXPORT_CLAUSE = re.compile(rf"export\s+(?:type\s+)?\{{([^}}]*)\}}\s*(?:from\s*{SPEC})?")
EXPORT_STAR = re.compile(rf"export\s+(?:type\s+)?\*\s*(?:as\s+({IDENTIFIER})\s*)?from\s*{SPEC}")
IMPORT = re.compile(rf"import\s+(?:type\s+)?(?:({IDENTIFIER})\s*,?\s*)?(?:\{{([^}}]*)\}})?\s*"
                    rf"(?:\*\s*as\s+{IDENTIFIER}\s*)?from\s*{SPEC}")
MEMBER = re.compile(
    rf"((?:(?:public|static|readonly|async|override|abstract|declare|accessor)\s+)*)"
    rf"(?:(?:get|set)\s+(?=[\w$\[]))?\*?\s*({IDENTIFIER}|\[[^\]]*\])\s*[?!]?\s*[(<:=;]")
HIDDEN_MEMBER = re.compile(r"(?:private|protected)\b|#")
REGEX_PREFIX = set("(,=:[!&|?{};+-*%<>~^") | {""}


def git(path, *args):
    """Ejecuta Git sin intérprete de comandos ni entrada interactiva."""
    return subprocess.check_output(
        ["git", "-C", str(path), *args], text=True, timeout=120,
        stdin=subprocess.DEVNULL,
    )


def read_sources(repo_path, commit, package_dirs):
    """Manifiestos y fuentes `.ts` de los paquetes, tomados del commit fijado."""
    tracked = git(repo_path, "ls-tree", "-r", "--name-only", commit, "--",
                  *package_dirs).splitlines()
    manifests = {f"{directory}/package.json" for directory in package_dirs}
    selected = [name for name in tracked if name in manifests
                or (name.endswith(SOURCE_SUFFIXES) and not EXCLUDED.search(name))]
    return {name: git(repo_path, "show", f"{commit}:{name}") for name in sorted(selected)}


def _blank(chars, start, end):
    for index in range(start, end):
        if chars[index] != "\n":
            chars[index] = " "


def _mask(text, keep_strings=False):
    """Vacía comentarios, cadenas y regex conservando posiciones y saltos de línea."""
    chars = list(text)
    index, length, previous = 0, len(text), ""
    while index < length:
        char = text[index]
        if text.startswith("//", index):
            end = text.find("\n", index)
            end = length if end < 0 else end
            _blank(chars, index, end)
            index = end
            continue
        if text.startswith("/*", index):
            end = text.find("*/", index + 2)
            end = length if end < 0 else end + 2
            _blank(chars, index, end)
            index = end
            continue
        if char in "\"'`" or (char == "/" and previous in REGEX_PREFIX):
            end = index + 1
            in_class = False
            while end < length:
                current = text[end]
                if current == "\\":
                    end += 2
                    continue
                if char == "/":
                    if current == "\n":
                        break
                    if current == "[":
                        in_class = True
                    elif current == "]":
                        in_class = False
                    elif current == "/" and not in_class:
                        break
                elif current == char:
                    break
                end += 1
            if not keep_strings:
                _blank(chars, index + 1, min(end, length))
            index = end + 1
            previous = "x"
            continue
        if not char.isspace():
            previous = char
        index += 1
    return "".join(chars)


@dataclass
class Declaration:
    name: str
    kind: str
    path: str
    lines: list = field(default_factory=list)       # (línea, firma) por sobrecarga
    fields: list = field(default_factory=list)      # campos de interfaz
    members: dict = field(default_factory=dict)     # nombre -> [(línea, firma)]


@dataclass
class Module:
    path: str
    declarations: dict
    exports: list            # (nombre exportado, forma, datos)
    imports: dict            # nombre local -> (especificador, nombre original)


def _line_depths(path, masked):
    depths, brace, paren = [], 0, 0
    for line in masked.split("\n"):
        depths.append((brace, paren))
        for char in line:
            brace += (char == "{") - (char == "}")
            paren += (char == "(") - (char == ")")
            if brace < 0 or paren < 0:
                raise ValueError(f"No se pudo analizar {path}: llaves o paréntesis desequilibrados")
    if (brace, paren) != (0, 0):
        raise ValueError(f"No se pudo analizar {path}: llaves o paréntesis desequilibrados")
    return depths


def _signature(lines, depths, index):
    """Firma de la declaración: su línea más las continuaciones dentro de paréntesis."""
    parts = [lines[index]]
    end = index + 1
    while end < len(lines) and depths[end][1] > depths[index][1]:
        parts.append(lines[end])
        end += 1
    text = " ".join(" ".join(parts).split())
    return _strip_body(re.sub(r"\(\s+", "(", re.sub(r",?\s*\)", ")", text)))


def _strip_body(text):
    """Quita el cuerpo final (`{`, `{ … }` o `;`) sin tocar tipos ni valores por defecto."""
    text = text.rstrip().removesuffix(";").rstrip()
    if text.endswith("{"):
        return text[:-1].rstrip()
    if text.endswith("}"):
        braces = parens = 0
        for index in range(len(text) - 1, -1, -1):
            char = text[index]
            braces += (char == "}") - (char == "{")
            parens += (char == ")") - (char == "(")
            if braces == 0:
                return text[:index].rstrip() if parens == 0 else text
    return text


HEADER_LIMIT = 10


def _opening(lines, index):
    """Línea que abre el cuerpo; la cabecera puede continuar (`extends`) en varias líneas."""
    for offset in range(HEADER_LIMIT):
        current = index + offset
        if current >= len(lines) or (offset and ";" in lines[current]):
            break
        if "{" in lines[current]:
            return current
    return index


def _body(lines, depths, index):
    """Índices de las líneas del cuerpo de una clase o interfaz multilínea."""
    level = depths[index][0]
    end = _opening(lines, index) + 1
    while end < len(lines) and depths[end][0] > level:
        yield end
        end += 1


def _members(declaration, original, masked, depths, index):
    level = depths[index][0] + 1
    for line_index in _body(masked, depths, index):
        if depths[line_index] != (level, 0):
            continue
        text = masked[line_index].strip()
        if not text or text.startswith(("}", "@")) or HIDDEN_MEMBER.match(text):
            continue
        match = MEMBER.match(text)
        if not match:
            continue
        name = match[2]
        if declaration.kind == "interface":
            declaration.fields.append(name)
        else:
            declaration.members.setdefault(name, []).append(
                (line_index + 1, _signature(original, depths, line_index)))
    if declaration.kind == "interface" and not declaration.fields:
        inline = re.search(r"\{(.*)\}", masked[_opening(masked, index)])
        if inline:
            declaration.fields = re.findall(rf"({IDENTIFIER})\??\s*:", inline[1])


def _names(clause):
    """Pares (original, exportado) de `{ a, type b as c }`."""
    result = []
    for item in clause.split(","):
        words = item.split()
        if words and words[0] == "type":
            words = words[1:]
        if not words:
            continue
        result.append((words[0], words[2] if len(words) == 3 and words[1] == "as" else words[0]))
    return result


def _specifier(original, match):
    start, end = match.span("spec")
    return original[start + 1:end - 1] if start >= 0 else None


def parse_module(path, text):
    masked_text = _mask(text)
    original, masked = text.split("\n"), masked_text.split("\n")
    depths = _line_depths(path, masked_text)
    declarations, exports, imports = {}, [], {}
    offsets = [0]
    for line in original:
        offsets.append(offsets[-1] + len(line) + 1)
    for index, line in enumerate(masked):
        if depths[index] != (0, 0) or not line.strip():
            continue
        start = offsets[index] + len(line) - len(line.lstrip())
        if match := EXPORT_STAR.match(masked_text, start):
            spec = _specifier(text, match)
            exports.append((match[1], "namespace", (spec, index + 1)) if match[1]
                           else (None, "star", spec))
        elif match := EXPORT_CLAUSE.match(masked_text, start):
            spec = _specifier(text, match)
            for local, exported in _names(match[1]):
                exports.append((exported, "from" if spec else "local", (spec, local)))
        elif match := IMPORT.match(masked_text, start):
            spec = _specifier(text, match)
            if match[1]:
                imports[match[1]] = (spec, "default")
            for original_name, local in _names(match[2] or ""):
                imports[local] = (spec, original_name)
        elif match := DECLARATION.match(masked_text, start):
            kind, name = match[2].rstrip("*"), match[3]
            declaration = declarations.setdefault(name, Declaration(name, kind, path))
            declaration.lines.append((index + 1, _signature(original, depths, index)))
            if kind in ("class", "interface") and len(declaration.lines) == 1:
                _members(declaration, original, masked, depths, index)
            if match[1]:
                exports.append((name, "local", (None, name)))
    return Module(path, declarations, exports, imports)


def _first_source(base, files):
    for candidate in (base + ".ts", base + ".tsx", base + "/index.ts"):
        if candidate in files:
            return candidate
    return None


class Inventory:
    """Módulos analizados y exportaciones resueltas, memorizados por ruta."""

    def __init__(self, files):
        self.files = files
        self.modules = {}
        self.resolved = {}

    def module(self, path):
        if path not in self.modules:
            self.modules[path] = parse_module(path, self.files[path])
        return self.modules[path]

    def resolve_path(self, importer, spec):
        if not spec.startswith("."):
            return None
        base = posixpath.normpath(posixpath.join(posixpath.dirname(importer), spec))
        if base.endswith(SOURCE_SUFFIXES) and base in self.files:
            return base
        found = _first_source(re.sub(r"\.(?:[mc]?js|jsx)$", "", base), self.files)
        if found is None:
            raise ValueError(f"Reexportación sin resolver en {importer}: {spec}")
        return found

    def exported(self, path):
        """Nombre exportado -> declaración (o reexportación externa); un ciclo aporta {}."""
        if path in self.resolved:
            return self.resolved[path]
        self.resolved[path] = {}
        result = {}
        for name, form, data in self.module(path).exports:
            if form == "star":
                target = self.resolve_path(path, data)
                if target:
                    for key, value in self.exported(target).items():
                        if key != "default":
                            result.setdefault(key, value)
            elif form == "namespace":
                result[name] = Declaration(name, "namespace", path,
                                           [(data[1], f"export * as {name} from \"{data[0]}\"")])
            else:
                result[name] = self.lookup(path, form, data, name)
        self.resolved[path] = result
        return result

    def lookup(self, path, form, data, exported):
        module = self.module(path)
        spec, original = data
        if form == "local":
            if original in module.declarations:
                return module.declarations[original]
            if original not in module.imports:
                raise ValueError(f"Exportación sin declaración en {path}: {original}")
            spec, original = module.imports[original]
        target = self.resolve_path(path, spec)
        if target is None:
            return Declaration(exported, "reexport", path,
                               [(1, f"export {{ {original} }} from \"{spec}\"")])
        found = self.exported(target).get(original)
        if found is None:
            raise ValueError(f"{target} no exporta {original} (pedido por {path})")
        return found


def _entry_points(directory, manifest):
    exports = manifest.get("exports")
    if exports is None:
        exports = {".": manifest.get("types") or manifest.get("module") or manifest.get("main")}
    elif isinstance(exports, str):
        exports = {".": exports}
    for subpath, target in sorted(exports.items()):
        while isinstance(target, dict):
            target = next((target[key] for key in ("types", "import", "default", "require")
                           if key in target), None)
        if isinstance(target, str) and not target.endswith(".json"):
            yield subpath, target


TSUP_ENTRY = re.compile(r"\bentry\s*:\s*(\{[^{}]*\}|\[[^\[\]]*\])")
TSUP_PAIR = re.compile(r"""(?:(["'])([^"'\n]+)\1|([A-Za-z_$][\w$]*))\s*:\s*(["'])([^"'\n]+)\4""")
TSUP_ITEM = re.compile(r"""(["'])([^"'\n]+)\1""")
STRIP_EXTENSION = re.compile(r"(?:\.d)?\.(?:[mc]?js|tsx?)$")


def _tsup_entries(directory, files):
    """Salida de `dist/` -> fuente, leída como texto del `entry` de tsup."""
    text = files.get(f"{directory}/tsup.config.ts")
    match = TSUP_ENTRY.search(_mask(text, keep_strings=True)) if text else None
    if not match:
        return {}
    block = match[1]
    if block.startswith("["):
        sources = [item[2] for item in TSUP_ITEM.finditer(block)]
        pairs = [(posixpath.basename(STRIP_EXTENSION.sub("", source)), source) for source in sources]
    else:
        pairs = [(pair[2] or pair[3], pair[5]) for pair in TSUP_PAIR.finditer(block)]
    return {output: posixpath.normpath(f"{directory}/{source.removeprefix('./')}")
            for output, source in pairs}


def _source_for(directory, subpath, target, files, tsup):
    relative = posixpath.normpath(target.removeprefix("./"))
    output = STRIP_EXTENSION.sub("", relative.removeprefix("dist/"))
    mapped = tsup.get(output)
    if mapped is not None:
        if mapped not in files:
            raise ValueError(f"Punto de entrada ausente: {directory} {subpath} -> {mapped}")
        return mapped
    if relative.startswith("dist/"):
        relative = "src/" + relative.removeprefix("dist/")
    base = STRIP_EXTENSION.sub("", relative)
    found = _first_source(f"{directory}/{base}", files)
    if found is not None:
        return found
    raise ValueError(f"Punto de entrada ausente: {directory} {subpath} -> {directory}/{base}.ts")


def _row(repository, commit, identifier, item):
    signatures = " | ".join(signature for _, signature in item["lines"])
    if item["aliases"]:
        signatures += f" [alias: {', '.join(sorted(item['aliases']))}]"
    signatures += f" [exportado: {', '.join(sorted(item['exported']))}]"
    url = f"https://github.com/neo4j-labs/{repository}/blob/{commit}/{item['path']}"
    source_ref = "; ".join(f"{url}#L{line}" for line, _ in item["lines"])
    return dict(zip(COLUMNS, (identifier, signatures, source_ref, item["mode"], "por_verificar",
                              "", "", "no_implementado", DEFAULT_GAP)))


def build_rows(repository, commit, files, package_dirs):
    """Filas `ts:<ruta>:<Símbolo[.miembro]>` de las exportaciones públicas."""
    inventory = Inventory(files)
    collected = {}

    def collect(identifier, mode, path, lines, label, alias=None):
        item = collected.setdefault(identifier, {"mode": mode, "path": path, "lines": lines,
                                                 "exported": set(), "aliases": set()})
        item["exported"].add(label)
        if alias:
            item["aliases"].add(alias)

    for directory in package_dirs:
        manifest_path = f"{directory}/package.json"
        if manifest_path not in files:
            raise ValueError(f"Fuente obligatoria ausente: {manifest_path}")
        manifest = json.loads(files[manifest_path])
        tsup = _tsup_entries(directory, files)
        for subpath, target in _entry_points(directory, manifest):
            label = f"{manifest.get('name', directory)}:{subpath}"
            entry = _source_for(directory, subpath, target, files, tsup)
            for exported, declaration in inventory.exported(entry).items():
                base = f"ts:{declaration.path}:{declaration.name}"
                mode = "tipo_estatico" if declaration.kind in TYPE_KINDS else "declaracion_estatica"
                lines = list(declaration.lines)
                if declaration.fields:
                    lines = [(lines[0][0], f"{lines[0][1]}: {'; '.join(declaration.fields)}")]
                collect(base, mode, declaration.path, lines, label,
                        exported if exported != declaration.name else None)
                for member, member_lines in declaration.members.items():
                    collect(f"{base}.{member}", "declaracion_estatica", declaration.path,
                            member_lines, label)
    rows = [_row(repository, commit, identifier, item) for identifier, item in collected.items()]
    return sorted(rows, key=lambda row: row["id"])
