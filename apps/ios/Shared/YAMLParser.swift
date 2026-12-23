import Foundation

enum YAMLValue: Equatable {
    case null
    case bool(Bool)
    case int(Int64)
    case double(Double)
    case string(String)
    case array([YAMLValue])
    case object([String: YAMLValue])

    var isNull: Bool {
        if case .null = self { return true }
        return false
    }

    var stringValue: String? {
        if case .string(let value) = self { return value }
        return nil
    }

    var scalarString: String? {
        switch self {
        case .string(let value): return value
        case .int(let value): return String(value)
        case .double(let value): return String(value)
        case .bool(let value): return value ? "true" : "false"
        case .null, .array, .object: return nil
        }
    }

    var intValue: Int64? {
        switch self {
        case .int(let value): return value
        default: return nil
        }
    }

    var boolValue: Bool? {
        if case .bool(let value) = self { return value }
        return nil
    }

    var arrayValue: [YAMLValue]? {
        if case .array(let value) = self { return value }
        return nil
    }

    var objectValue: [String: YAMLValue]? {
        if case .object(let value) = self { return value }
        return nil
    }

    var isActiveEmptyCheck: Bool {
        switch self {
        case .null: return false
        case .bool(let value): return value
        case .int, .double: return true
        case .string(let value): return !value.isEmpty
        case .array(let value): return !value.isEmpty
        case .object(let value): return !value.isEmpty
        }
    }

    subscript(key: String) -> YAMLValue? {
        guard case .object(let dict) = self else { return nil }
        return dict[key]
    }
}

/// Hardened, zero-dependency YAML 1.2 subset parser tailored for Clash configurations.
/// Error messages never echo raw scalar values or secrets.
enum YAMLParser {
    private static let maxDepth = 64
    private static let maxNodes = 100_000

    static func parse(_ input: String) throws -> YAMLValue {
        var text = input
        if text.hasPrefix("\u{FEFF}") {
            text.removeFirst()
        }
        text = text.replacingOccurrences(of: "\r\n", with: "\n")
            .replacingOccurrences(of: "\r", with: "\n")
        let parser = ParserState(text: text)
        return try parser.parseDocument()
    }

    private struct Line {
        let number: Int
        let indent: Int
        let content: [Unicode.Scalar]
        let raw: [Unicode.Scalar]
    }

    private final class ParserState {
        let lines: [Line]
        var index: Int = 0
        var nodeCount: Int = 0
        var anchors: [String: YAMLValue] = [:]
        var activeAliases: Set<String> = []

        init(text: String) {
            var parsed: [Line] = []
            let rawLines = text.split(separator: "\n", omittingEmptySubsequences: false)
            for (offset, slice) in rawLines.enumerated() {
                let scalars = Array(slice.unicodeScalars)
                var indent = 0
                while indent < scalars.count && scalars[indent] == " " {
                    indent += 1
                }
                let content = Array(scalars[indent...])
                parsed.append(Line(number: offset + 1, indent: indent, content: content, raw: scalars))
            }
            self.lines = parsed
        }

        private func fail(line: Int, _ reason: String) throws -> Never {
            throw ConfigurationError(message: "YAML 解析失败（第 \(line) 行）：\(reason)")
        }

        private func countNode(line: Int, adding amount: Int = 1) throws {
            let (next, overflow) = nodeCount.addingReportingOverflow(amount)
            if overflow || next > YAMLParser.maxNodes {
                try fail(line: line, "文档结构过大或存在过深的别名展开。")
            }
            nodeCount = next
        }

        private func countValueNodes(_ value: YAMLValue, line: Int, depth: Int = 0) throws {
            if depth > YAMLParser.maxDepth {
                try fail(line: line, "嵌套层级超过上限。")
            }
            try countNode(line: line)
            switch value {
            case .array(let items):
                for item in items {
                    try countValueNodes(item, line: line, depth: depth + 1)
                }
            case .object(let dict):
                for (_, item) in dict {
                    try countValueNodes(item, line: line, depth: depth + 1)
                }
            case .null, .bool, .int, .double, .string:
                break
            }
        }

        private func isDocumentStart(_ line: Line) -> Bool {
            guard line.indent == 0, line.content.count >= 3 else { return false }
            guard line.content[0] == "-", line.content[1] == "-", line.content[2] == "-" else { return false }
            return line.content.count == 3 || isWhitespace(line.content[3])
        }

        private func isDocumentEnd(_ line: Line) -> Bool {
            guard line.indent == 0, line.content.count >= 3 else { return false }
            guard line.content[0] == ".", line.content[1] == ".", line.content[2] == "." else { return false }
            return line.content.count == 3 || isWhitespace(line.content[3])
        }

        private func isBlankOrComment(_ line: Line) -> Bool {
            if line.content.isEmpty { return true }
            if line.content[0] == "#" { return true }
            return line.content.allSatisfy(isWhitespace)
        }

        private func skipTrivia() {
            while index < lines.count {
                let line = lines[index]
                if isBlankOrComment(line) {
                    index += 1
                    continue
                }
                break
            }
        }

        private func isWhitespace(_ s: Unicode.Scalar) -> Bool {
            s == " " || s == "\t"
        }

        private func isAnchorChar(_ s: Unicode.Scalar) -> Bool {
            !isWhitespace(s) && s != "," && s != "[" && s != "]" && s != "{" && s != "}"
        }

        private func checkNoLeadingTab(_ line: Line) throws {
            if line.content.first == "\t" {
                try fail(line: line.number, "缩进不支持制表符（Tab），请改用空格。")
            }
        }

        func parseDocument() throws -> YAMLValue {
            skipTrivia()
            if index < lines.count && isDocumentStart(lines[index]) {
                let marker = lines[index]
                let tail = trimLeadingWhitespace(Array(marker.content[3...]))
                let stripped = stripComment(tail)
                index += 1
                if !stripped.isEmpty {
                    let result = try parseInlineOrAnchored(stripped, line: marker.number, parentIndent: 0, depth: 0)
                    return result
                }
                skipTrivia()
            }
            if index >= lines.count || isDocumentEnd(lines[index]) {
                return .null
            }
            let line = lines[index]
            try checkNoLeadingTab(line)
            let result = try parseNode(minIndent: line.indent, depth: 0)
            skipTrivia()
            if index < lines.count && isDocumentEnd(lines[index]) {
                index += 1
            }
            skipTrivia()
            if index < lines.count && !isDocumentStart(lines[index]) && !isDocumentEnd(lines[index]) {
                try fail(line: lines[index].number, "存在无法识别的多余内容或缩进错误。")
            }
            return result
        }

        private func parseNode(minIndent: Int, depth: Int) throws -> YAMLValue {
            if depth > YAMLParser.maxDepth {
                try fail(line: currentLineNumber, "嵌套层级超过上限。")
            }
            skipTrivia()
            guard index < lines.count else { return .null }
            let line = lines[index]
            try checkNoLeadingTab(line)
            if isDocumentEnd(line) || isDocumentStart(line) || line.indent < minIndent {
                return .null
            }
            if isSequenceIndicator(line.content) {
                return try parseBlockSequence(expectedIndent: line.indent, depth: depth)
            }
            if findMappingColon(in: line.content, allowFlow: false) != nil {
                return try parseBlockMapping(expectedIndent: line.indent, depth: depth)
            }
            // Anchored block or inline scalar/flow value.
            let stripped = stripComment(line.content)
            let (anchor, remainder) = try extractAnchor(from: stripped, line: line.number)
            index += 1
            if let anchor, remainder.isEmpty {
                let value = try parseNode(minIndent: line.indent + 1, depth: depth + 1)
                anchors[anchor] = value
                return value
            }
            if isBlockScalarHeader(remainder) {
                let value = try parseBlockScalar(header: remainder, parentIndent: line.indent, line: line.number)
                try countNode(line: line.number)
                if let anchor { anchors[anchor] = value }
                return value
            }
            if let first = remainder.first, first == "{" || first == "[" {
                let value = try parseFlowFromLines(initial: remainder, line: line.number, depth: depth + 1)
                if let anchor { anchors[anchor] = value }
                return value
            }
            let value = try parseScalar(remainder, line: line.number, anchor: anchor)
            return value
        }

        private var currentLineNumber: Int {
            if index < lines.count { return lines[index].number }
            return lines.last?.number ?? 1
        }

        private func isSequenceIndicator(_ content: [Unicode.Scalar]) -> Bool {
            guard let first = content.first, first == "-" else { return false }
            return content.count == 1 || isWhitespace(content[1])
        }

        private func isBlockScalarHeader(_ scalars: [Unicode.Scalar]) -> Bool {
            guard let first = scalars.first, first == "|" || first == ">" else { return false }
            var pos = 1
            while pos < scalars.count {
                let s = scalars[pos]
                if s == "-" || s == "+" || (s.value >= 0x31 && s.value <= 0x39) {
                    pos += 1
                } else {
                    return false
                }
            }
            return true
        }

        private func parseBlockSequence(expectedIndent: Int, depth: Int) throws -> YAMLValue {
            if depth > YAMLParser.maxDepth {
                try fail(line: currentLineNumber, "嵌套层级超过上限。")
            }
            var items: [YAMLValue] = []
            while index < lines.count {
                skipTrivia()
                guard index < lines.count else { break }
                let line = lines[index]
                try checkNoLeadingTab(line)
                if isDocumentEnd(line) || isDocumentStart(line) || line.indent < expectedIndent {
                    break
                }
                if line.indent > expectedIndent {
                    try fail(line: line.number, "列表项缩进不一致。")
                }
                guard isSequenceIndicator(line.content) else {
                    break
                }
                try countNode(line: line.number)

                // Compute column after '-' and whitespace.
                var afterDash = 1
                while afterDash < line.content.count && line.content[afterDash] == " " {
                    afterDash += 1
                }
                let entryIndent = expectedIndent + afterDash
                let rawRest = Array(line.content[afterDash...])
                let rest = stripComment(rawRest)
                index += 1

                if rest.isEmpty {
                    skipTrivia()
                    if index < lines.count && !isDocumentEnd(lines[index]) && !isDocumentStart(lines[index]) {
                        let nextLine = lines[index]
                        if nextLine.indent > expectedIndent {
                            items.append(try parseNode(minIndent: nextLine.indent, depth: depth + 1))
                        } else {
                            items.append(.null)
                        }
                    } else {
                        items.append(.null)
                    }
                    continue
                }

                // Nested sequence starting on the same line: "- - item"
                if isSequenceIndicator(rest) {
                    let synthetic = Line(number: line.number, indent: entryIndent, content: rawRest, raw: line.raw)
                    var subParser = SubSequenceBridge(parent: self, firstLine: synthetic, minIndent: entryIndent, depth: depth + 1)
                    items.append(try subParser.parse())
                    continue
                }

                // Compact mapping inside sequence: "- name: foo"
                if let colonIdx = findMappingColon(in: rest, allowFlow: false) {
                    let keyRaw = trimTrailingWhitespace(Array(rest[..<colonIdx]))
                    let valueRaw = trimLeadingWhitespace(Array(rest[(colonIdx + 1)...]))
                    var map: [String: YAMLValue] = [:]
                    var mergeValues: [[String: YAMLValue]] = []
                    let keyText = try parseMappingKey(keyRaw, line: line.number)
                    let val = try parseMappingValue(valueRaw, line: line.number, parentIndent: entryIndent, depth: depth + 1)
                    if keyText == "<<" && !isQuoted(keyRaw) {
                        mergeValues.append(contentsOf: try extractMergeDicts(from: val, line: line.number))
                    } else {
                        map[keyText] = val
                    }
                    // Consume sibling keys aligned at entryIndent.
                    try parseBlockMappingEntries(expectedIndent: entryIndent, depth: depth + 1, into: &map, merges: &mergeValues)
                    items.append(.object(applyMerges(merges: mergeValues, overrides: map)))
                    continue
                }

                // Anchored block or flow/scalar item.
                let (anchor, remainder) = try extractAnchor(from: rest, line: line.number)
                if let anchor, remainder.isEmpty {
                    let value = try parseNode(minIndent: entryIndent, depth: depth + 1)
                    anchors[anchor] = value
                    items.append(value)
                } else if isBlockScalarHeader(remainder) {
                    let value = try parseBlockScalar(header: remainder, parentIndent: expectedIndent, line: line.number)
                    try countNode(line: line.number)
                    if let anchor { anchors[anchor] = value }
                    items.append(value)
                } else if let first = remainder.first, first == "{" || first == "[" {
                    let value = try parseFlowFromLines(initial: remainder, line: line.number, depth: depth + 1)
                    if let anchor { anchors[anchor] = value }
                    items.append(value)
                } else {
                    items.append(try parseScalar(remainder, line: line.number, anchor: anchor))
                }
            }
            return .array(items)
        }

        private struct SubSequenceBridge {
            let parent: ParserState
            let firstLine: Line
            let minIndent: Int
            let depth: Int

            mutating func parse() throws -> YAMLValue {
                var linesCopy = parent.lines
                linesCopy.insert(firstLine, at: parent.index)
                let savedIndex = parent.index
                let bridge = ParserState(existingLines: linesCopy, startIndex: savedIndex, anchors: parent.anchors, nodeCount: parent.nodeCount, activeAliases: parent.activeAliases)
                let value = try bridge.parseBlockSequence(expectedIndent: minIndent, depth: depth)
                parent.index = max(0, bridge.index - 1)
                parent.anchors = bridge.anchors
                parent.nodeCount = bridge.nodeCount
                return value
            }
        }

        private init(existingLines: [Line], startIndex: Int, anchors: [String: YAMLValue], nodeCount: Int, activeAliases: Set<String>) {
            self.lines = existingLines
            self.index = startIndex
            self.anchors = anchors
            self.nodeCount = nodeCount
            self.activeAliases = activeAliases
        }

        private func parseBlockMapping(expectedIndent: Int, depth: Int) throws -> YAMLValue {
            var map: [String: YAMLValue] = [:]
            var mergeValues: [[String: YAMLValue]] = []
            try parseBlockMappingEntries(expectedIndent: expectedIndent, depth: depth, into: &map, merges: &mergeValues)
            return .object(applyMerges(merges: mergeValues, overrides: map))
        }

        private func parseBlockMappingEntries(
            expectedIndent: Int,
            depth: Int,
            into map: inout [String: YAMLValue],
            merges: inout [[String: YAMLValue]]
        ) throws {
            if depth > YAMLParser.maxDepth {
                try fail(line: currentLineNumber, "嵌套层级超过上限。")
            }
            while index < lines.count {
                skipTrivia()
                guard index < lines.count else { break }
                let line = lines[index]
                try checkNoLeadingTab(line)
                if isDocumentEnd(line) || isDocumentStart(line) || line.indent < expectedIndent {
                    break
                }
                if line.indent > expectedIndent {
                    try fail(line: line.number, "映射缩进不一致。")
                }
                if isSequenceIndicator(line.content) {
                    break
                }
                let stripped = stripComment(line.content)
                guard let colonIdx = findMappingColon(in: stripped, allowFlow: false) else {
                    try fail(line: line.number, "缺少键值分隔符「:」。")
                }
                try countNode(line: line.number)
                let keyRaw = trimTrailingWhitespace(Array(stripped[..<colonIdx]))
                let valueRaw = trimLeadingWhitespace(Array(stripped[(colonIdx + 1)...]))
                let keyText = try parseMappingKey(keyRaw, line: line.number)
                index += 1
                let value = try parseMappingValue(valueRaw, line: line.number, parentIndent: expectedIndent, depth: depth + 1)
                if keyText == "<<" && !isQuoted(keyRaw) {
                    merges.append(contentsOf: try extractMergeDicts(from: value, line: line.number))
                } else {
                    map[keyText] = value
                }
            }
        }

        private func parseMappingValue(_ valueRaw: [Unicode.Scalar], line: Int, parentIndent: Int, depth: Int) throws -> YAMLValue {
            if depth > YAMLParser.maxDepth {
                try fail(line: line, "嵌套层级超过上限。")
            }
            if valueRaw.isEmpty {
                skipTrivia()
                guard index < lines.count else { return .null }
                let nextLine = lines[index]
                if isDocumentEnd(nextLine) || isDocumentStart(nextLine) {
                    return .null
                }
                if nextLine.indent > parentIndent {
                    return try parseNode(minIndent: nextLine.indent, depth: depth)
                }
                // Clash YAML commonly puts block sequence items at the same indent as the mapping key.
                if nextLine.indent == parentIndent && isSequenceIndicator(nextLine.content) {
                    return try parseBlockSequence(expectedIndent: parentIndent, depth: depth)
                }
                return .null
            }
            let (anchor, remainder) = try extractAnchor(from: valueRaw, line: line)
            if let anchor, remainder.isEmpty {
                skipTrivia()
                guard index < lines.count else {
                    anchors[anchor] = .null
                    return .null
                }
                let nextLine = lines[index]
                let value: YAMLValue
                if isDocumentEnd(nextLine) || isDocumentStart(nextLine) {
                    value = .null
                } else if nextLine.indent > parentIndent {
                    value = try parseNode(minIndent: nextLine.indent, depth: depth)
                } else if nextLine.indent == parentIndent && isSequenceIndicator(nextLine.content) {
                    value = try parseBlockSequence(expectedIndent: parentIndent, depth: depth)
                } else {
                    value = .null
                }
                anchors[anchor] = value
                return value
            }
            if isBlockScalarHeader(remainder) {
                let value = try parseBlockScalar(header: remainder, parentIndent: parentIndent, line: line)
                try countNode(line: line)
                if let anchor { anchors[anchor] = value }
                return value
            }
            if let first = remainder.first, first == "{" || first == "[" {
                let value = try parseFlowFromLines(initial: remainder, line: line, depth: depth)
                if let anchor { anchors[anchor] = value }
                return value
            }
            return try parseScalar(remainder, line: line, anchor: anchor)
        }

        private func parseInlineOrAnchored(_ scalars: [Unicode.Scalar], line: Int, parentIndent: Int, depth: Int) throws -> YAMLValue {
            let (anchor, remainder) = try extractAnchor(from: scalars, line: line)
            if let first = remainder.first, first == "{" || first == "[" {
                let value = try parseFlowFromLines(initial: remainder, line: line, depth: depth)
                if let anchor { anchors[anchor] = value }
                return value
            }
            return try parseScalar(remainder, line: line, anchor: anchor)
        }

        private func extractMergeDicts(from value: YAMLValue, line: Int) throws -> [[String: YAMLValue]] {
            switch value {
            case .object(let dict):
                return [dict]
            case .array(let items):
                var result: [[String: YAMLValue]] = []
                for item in items {
                    guard case .object(let dict) = item else {
                        try fail(line: line, "YAML 合并键（<<）只能引用映射对象。")
                    }
                    result.append(dict)
                }
                return result
            default:
                try fail(line: line, "YAML 合并键（<<）只能引用映射对象。")
            }
        }

        private func applyMerges(merges: [[String: YAMLValue]], overrides: [String: YAMLValue]) -> [String: YAMLValue] {
            if merges.isEmpty { return overrides }
            var merged: [String: YAMLValue] = [:]
            for dict in merges.reversed() {
                for (k, v) in dict {
                    merged[k] = v
                }
            }
            for (k, v) in overrides {
                merged[k] = v
            }
            return merged
        }

        private func isQuoted(_ scalars: [Unicode.Scalar]) -> Bool {
            guard let first = scalars.first else { return false }
            return first == "'" || first == "\""
        }

        private func parseMappingKey(_ raw: [Unicode.Scalar], line: Int) throws -> String {
            guard !raw.isEmpty else {
                try fail(line: line, "映射键不能为空。")
            }
            if raw[0] == "'" {
                return try parseSingleQuoted(raw, line: line)
            }
            if raw[0] == "\"" {
                return try parseDoubleQuoted(raw, line: line)
            }
            let text = String(String.UnicodeScalarView(raw))
            if text.hasPrefix("&") || text.hasPrefix("*") {
                try fail(line: line, "暂不支持在映射键上使用锚点或别名。")
            }
            return text
        }

        private func extractAnchor(from scalars: [Unicode.Scalar], line: Int) throws -> (String?, [Unicode.Scalar]) {
            guard let first = scalars.first, first == "&" else {
                return (nil, scalars)
            }
            var pos = 1
            while pos < scalars.count && isAnchorChar(scalars[pos]) {
                pos += 1
            }
            guard pos > 1 else {
                try fail(line: line, "锚点名称无效。")
            }
            let name = String(String.UnicodeScalarView(scalars[1..<pos]))
            let rest = trimLeadingWhitespace(Array(scalars[pos...]))
            return (name, rest)
        }

        private func parseBlockScalar(header: [Unicode.Scalar], parentIndent: Int, line: Int) throws -> YAMLValue {
            let folded = header[0] == ">"
            var chomp: Character = "c" // clip, strip '-', keep '+'
            var explicitIndent: Int?
            for s in header[1...] {
                if s == "-" { chomp = "s" }
                else if s == "+" { chomp = "k" }
                else if s.value >= 0x31 && s.value <= 0x39 {
                    explicitIndent = Int(s.value - 0x30)
                }
            }

            var blockIndent: Int? = explicitIndent.map { parentIndent + $0 }
            var rawBlockLines: [String] = []
            while index < lines.count {
                let current = lines[index]
                if current.content.isEmpty || current.content.allSatisfy(isWhitespace) {
                    if let bi = blockIndent, current.raw.count > bi {
                        rawBlockLines.append(String(String.UnicodeScalarView(current.raw[bi...])))
                    } else {
                        rawBlockLines.append("")
                    }
                    index += 1
                    continue
                }
                if blockIndent == nil {
                    if current.indent <= parentIndent { break }
                    blockIndent = current.indent
                }
                guard let bi = blockIndent, current.indent >= bi else {
                    break
                }
                rawBlockLines.append(String(String.UnicodeScalarView(current.raw[bi...])))
                index += 1
            }

            // Trim trailing empty lines according to chomp mode.
            var trailingEmpty = 0
            while let last = rawBlockLines.last, last.isEmpty {
                rawBlockLines.removeLast()
                trailingEmpty += 1
            }

            var body: String
            if folded {
                var result = ""
                for (i, text) in rawBlockLines.enumerated() {
                    if i > 0 {
                        let prev = rawBlockLines[i - 1]
                        if text.isEmpty || prev.isEmpty || text.hasPrefix(" ") || prev.hasPrefix(" ") {
                            result.append("\n")
                        } else {
                            result.append(" ")
                        }
                    }
                    result.append(text)
                }
                body = result
            } else {
                body = rawBlockLines.joined(separator: "\n")
            }

            if !rawBlockLines.isEmpty || chomp == "k" {
                switch chomp {
                case "s":
                    break
                case "k":
                    if !rawBlockLines.isEmpty {
                        body.append("\n")
                    }
                    body.append(String(repeating: "\n", count: trailingEmpty))
                default:
                    if !rawBlockLines.isEmpty {
                        body.append("\n")
                    }
                }
            }
            return .string(body)
        }

        private func parseFlowFromLines(initial: [Unicode.Scalar], line startLine: Int, depth: Int) throws -> YAMLValue {
            var buffer = initial
            while true {
                var flow = FlowCursor(scalars: buffer, line: startLine)
                if let value = try parseFlowValueIfComplete(&flow, depth: depth) {
                    flow.skipWhitespace()
                    if !flow.isAtEnd {
                        try fail(line: startLine, "流式集合后存在多余内容。")
                    }
                    return value
                }
                guard index < lines.count else {
                    try fail(line: startLine, "流式集合未正确闭合。")
                }
                let nextLine = lines[index]
                if isDocumentStart(nextLine) || isDocumentEnd(nextLine) {
                    try fail(line: startLine, "流式集合未正确闭合。")
                }
                index += 1
                buffer.append("\n")
                buffer.append(contentsOf: stripComment(nextLine.content))
            }
        }

        private func parseFlowValueIfComplete(_ cursor: inout FlowCursor, depth: Int) throws -> YAMLValue? {
            if depth > YAMLParser.maxDepth {
                try fail(line: cursor.line, "嵌套层级超过上限。")
            }
            cursor.skipWhitespace()
            guard !cursor.isAtEnd else { return nil }
            let ch = cursor.current
            if ch == "[" {
                return try parseFlowSequence(&cursor, depth: depth)
            } else if ch == "{" {
                return try parseFlowMapping(&cursor, depth: depth)
            }
            try fail(line: cursor.line, "预期流式集合。")
        }

        private func parseFlowSequence(_ cursor: inout FlowCursor, depth: Int) throws -> YAMLValue? {
            if depth > YAMLParser.maxDepth {
                try fail(line: cursor.line, "嵌套层级超过上限。")
            }
            cursor.advance() // '['
            var items: [YAMLValue] = []
            while true {
                cursor.skipWhitespace()
                if cursor.isAtEnd { return nil }
                if cursor.current == "]" {
                    cursor.advance()
                    return .array(items)
                }
                guard let item = try parseFlowItem(&cursor, depth: depth + 1, inMappingValue: false) else {
                    return nil
                }
                try countNode(line: cursor.line)
                items.append(item)
                cursor.skipWhitespace()
                if cursor.isAtEnd { return nil }
                if cursor.current == "," {
                    cursor.advance()
                    continue
                }
                if cursor.current == "]" {
                    cursor.advance()
                    return .array(items)
                }
                try fail(line: cursor.line, "流式列表缺少逗号或「]」。")
            }
        }

        private func parseFlowMapping(_ cursor: inout FlowCursor, depth: Int) throws -> YAMLValue? {
            if depth > YAMLParser.maxDepth {
                try fail(line: cursor.line, "嵌套层级超过上限。")
            }
            cursor.advance() // '{'
            var dict: [String: YAMLValue] = [:]
            var merges: [[String: YAMLValue]] = []
            while true {
                cursor.skipWhitespace()
                if cursor.isAtEnd { return nil }
                if cursor.current == "}" {
                    cursor.advance()
                    return .object(applyMerges(merges: merges, overrides: dict))
                }
                guard let (keyText, keyQuoted) = try parseFlowKey(&cursor) else {
                    return nil
                }
                cursor.skipWhitespace()
                if cursor.isAtEnd { return nil }
                let value: YAMLValue
                if cursor.current == ":" {
                    cursor.advance()
                    cursor.skipWhitespace()
                    if cursor.isAtEnd { return nil }
                    if cursor.current == "," || cursor.current == "}" {
                        value = .null
                    } else {
                        guard let parsed = try parseFlowItem(&cursor, depth: depth + 1, inMappingValue: true) else {
                            return nil
                        }
                        value = parsed
                    }
                } else if cursor.current == "," || cursor.current == "}" {
                    value = .null
                } else {
                    try fail(line: cursor.line, "流式映射缺少键值分隔符「:」。")
                }
                try countNode(line: cursor.line)
                if keyText == "<<" && !keyQuoted {
                    merges.append(contentsOf: try extractMergeDicts(from: value, line: cursor.line))
                } else {
                    dict[keyText] = value
                }
                cursor.skipWhitespace()
                if cursor.isAtEnd { return nil }
                if cursor.current == "," {
                    cursor.advance()
                    continue
                }
                if cursor.current == "}" {
                    cursor.advance()
                    return .object(applyMerges(merges: merges, overrides: dict))
                }
                try fail(line: cursor.line, "流式映射缺少逗号或「}」。")
            }
        }

        private func parseFlowKey(_ cursor: inout FlowCursor) throws -> (String, Bool)? {
            cursor.skipWhitespace()
            guard !cursor.isAtEnd else { return nil }
            if cursor.current == "'" {
                guard let s = try cursor.readSingleQuoted(fail: fail) else { return nil }
                return (s, true)
            }
            if cursor.current == "\"" {
                guard let s = try cursor.readDoubleQuoted(fail: fail) else { return nil }
                return (s, true)
            }
            var raw: [Unicode.Scalar] = []
            while !cursor.isAtEnd {
                let c = cursor.current
                if c == "," || c == "}" || c == "]" { break }
                if c == ":" && cursor.isFlowSeparatorAfterColon() { break }
                raw.append(c)
                cursor.advance()
            }
            let trimmed = trimTrailingWhitespace(raw)
            guard !trimmed.isEmpty else {
                try fail(line: cursor.line, "流式映射键不能为空。")
            }
            return (String(String.UnicodeScalarView(trimmed)), false)
        }

        private func parseFlowItem(_ cursor: inout FlowCursor, depth: Int, inMappingValue: Bool) throws -> YAMLValue? {
            if depth > YAMLParser.maxDepth {
                try fail(line: cursor.line, "嵌套层级超过上限。")
            }
            cursor.skipWhitespace()
            guard !cursor.isAtEnd else { return nil }

            var anchor: String?
            if cursor.current == "&" {
                cursor.advance()
                var nameScalars: [Unicode.Scalar] = []
                while !cursor.isAtEnd && isAnchorChar(cursor.current) {
                    nameScalars.append(cursor.current)
                    cursor.advance()
                }
                guard !nameScalars.isEmpty else {
                    try fail(line: cursor.line, "锚点名称无效。")
                }
                anchor = String(String.UnicodeScalarView(nameScalars))
                cursor.skipWhitespace()
                if cursor.isAtEnd { return nil }
            }

            let value: YAMLValue
            switch cursor.current {
            case "[":
                guard let v = try parseFlowSequence(&cursor, depth: depth) else { return nil }
                value = v
            case "{":
                guard let v = try parseFlowMapping(&cursor, depth: depth) else { return nil }
                value = v
            case "'":
                guard let s = try cursor.readSingleQuoted(fail: fail) else { return nil }
                value = .string(s)
            case "\"":
                guard let s = try cursor.readDoubleQuoted(fail: fail) else { return nil }
                value = .string(s)
            default:
                var raw: [Unicode.Scalar] = []
                while !cursor.isAtEnd {
                    let c = cursor.current
                    if c == "," || c == "]" || c == "}" { break }
                    if c == "#" && raw.last.map({ isWhitespace($0) || $0 == "\n" }) == true {
                        while !cursor.isAtEnd && cursor.current != "\n" {
                            cursor.advance()
                        }
                        break
                    }
                    raw.append(c)
                    cursor.advance()
                }
                let trimmed = trimTrailingWhitespace(raw)
                // Handle compact single-entry mapping inside flow sequence if not already a mapping value.
                if !inMappingValue, findMappingColon(in: trimmed, allowFlow: true) != nil {
                    guard let colonIdx = findMappingColon(in: trimmed, allowFlow: true) else {
                        try fail(line: cursor.line, "流式元素语法错误。")
                    }
                    let k = try parseMappingKey(trimTrailingWhitespace(Array(trimmed[..<colonIdx])), line: cursor.line)
                    let vRaw = trimLeadingWhitespace(Array(trimmed[(colonIdx + 1)...]))
                    let v = try parseScalar(vRaw, line: cursor.line, anchor: nil)
                    value = .object([k: v])
                } else {
                    value = try parseScalar(trimmed, line: cursor.line, anchor: nil)
                }
            }
            if let anchor { anchors[anchor] = value }
            return value
        }

        private func parseScalar(_ scalars: [Unicode.Scalar], line: Int, anchor: String?) throws -> YAMLValue {
            let trimmed = trimTrailingWhitespace(trimLeadingWhitespace(scalars))
            if trimmed.isEmpty {
                try countNode(line: line)
                if let anchor { anchors[anchor] = .null }
                return .null
            }
            let value: YAMLValue
            if trimmed[0] == "*" {
                let aliasName = String(String.UnicodeScalarView(trimmed[1...]))
                guard !aliasName.isEmpty, aliasName.unicodeScalars.allSatisfy(isAnchorChar) else {
                    try fail(line: line, "别名语法无效。")
                }
                guard !activeAliases.contains(aliasName) else {
                    try fail(line: line, "检测到循环别名引用。")
                }
                guard let resolved = anchors[aliasName] else {
                    try fail(line: line, "引用了未定义的锚点。")
                }
                activeAliases.insert(aliasName)
                defer { activeAliases.remove(aliasName) }
                try countValueNodes(resolved, line: line)
                value = resolved
            } else if trimmed[0] == "'" {
                try countNode(line: line)
                value = .string(try parseSingleQuoted(trimmed, line: line))
            } else if trimmed[0] == "\"" {
                try countNode(line: line)
                value = .string(try parseDoubleQuoted(trimmed, line: line))
            } else {
                try countNode(line: line)
                let text = String(String.UnicodeScalarView(trimmed))
                value = parsePlainScalar(text)
            }
            if let anchor { anchors[anchor] = value }
            return value
        }

        private func parseSingleQuoted(_ scalars: [Unicode.Scalar], line: Int) throws -> String {
            var cursor = FlowCursor(scalars: scalars, line: line)
            guard let text = try cursor.readSingleQuoted(fail: fail) else {
                try fail(line: line, "单引号字符串未闭合。")
            }
            cursor.skipWhitespace()
            if !cursor.isAtEnd {
                try fail(line: line, "单引号字符串后存在多余字符。")
            }
            return text
        }

        private func parseDoubleQuoted(_ scalars: [Unicode.Scalar], line: Int) throws -> String {
            var cursor = FlowCursor(scalars: scalars, line: line)
            guard let text = try cursor.readDoubleQuoted(fail: fail) else {
                try fail(line: line, "双引号字符串未闭合。")
            }
            cursor.skipWhitespace()
            if !cursor.isAtEnd {
                try fail(line: line, "双引号字符串后存在多余字符。")
            }
            return text
        }

        private func parsePlainScalar(_ text: String) -> YAMLValue {
            switch text {
            case "", "~", "null", "Null", "NULL":
                return .null
            case "true", "True", "TRUE":
                return .bool(true)
            case "false", "False", "FALSE":
                return .bool(false)
            default:
                break
            }

            if let parsedInt = parseYAMLInt(text) {
                return .int(parsedInt)
            }
            if let parsedDouble = parseYAMLDouble(text) {
                return .double(parsedDouble)
            }
            return .string(text)
        }

        private func parseYAMLInt(_ text: String) -> Int64? {
            if text.hasPrefix("0x") || text.hasPrefix("0X") {
                let hex = String(text.dropFirst(2))
                guard !hex.isEmpty, hex.unicodeScalars.allSatisfy(isHexDigit) else { return nil }
                return Int64(hex, radix: 16)
            }
            if text.hasPrefix("0o") || text.hasPrefix("0O") {
                let oct = String(text.dropFirst(2))
                guard !oct.isEmpty, oct.unicodeScalars.allSatisfy({ $0.value >= 0x30 && $0.value <= 0x37 }) else { return nil }
                return Int64(oct, radix: 8)
            }
            let body: Substring
            let negative: Bool
            if text.hasPrefix("-") {
                body = text.dropFirst()
                negative = true
            } else if text.hasPrefix("+") {
                body = text.dropFirst()
                negative = false
            } else {
                body = text[...]
                negative = false
            }
            guard !body.isEmpty, body.unicodeScalars.allSatisfy({ $0.value >= 0x30 && $0.value <= 0x39 }) else {
                return nil
            }
            // Preserve leading-zero multi-digit tokens (e.g., short-id "01234567" or numeric passwords).
            if body.count > 1 && body.first == "0" {
                return nil
            }
            return Int64(negative ? "-\(body)" : String(body), radix: 10)
        }

        private func parseYAMLDouble(_ text: String) -> Double? {
            let lower = text.lowercased()
            if lower == ".inf" || lower == "+.inf" { return .infinity }
            if lower == "-.inf" { return -.infinity }
            if lower == ".nan" { return .nan }
            // Must contain '.' or exponent marker to avoid re-parsing strings as ints/floats.
            guard text.contains(".") || text.contains("e") || text.contains("E") else { return nil }
            let allowed = text.unicodeScalars.allSatisfy { s in
                (s.value >= 0x30 && s.value <= 0x39) || s == "." || s == "+" || s == "-" || s == "e" || s == "E"
            }
            guard allowed else { return nil }
            return Double(text)
        }

        private func stripComment(_ scalars: [Unicode.Scalar]) -> [Unicode.Scalar] {
            var inSingle = false
            var inDouble = false
            var escaped = false
            for i in scalars.indices {
                let c = scalars[i]
                if inSingle {
                    if c == "'" {
                        if i + 1 < scalars.count && scalars[i + 1] == "'" {
                            continue
                        }
                        if i > 0 && scalars[i - 1] == "'" {
                            continue
                        }
                        inSingle = false
                    }
                    continue
                }
                if inDouble {
                    if escaped {
                        escaped = false
                    } else if c == "\\" {
                        escaped = true
                    } else if c == "\"" {
                        inDouble = false
                    }
                    continue
                }
                if c == "'" {
                    // Only treat as single-quoted start if at beginning or preceded by whitespace / delimiter.
                    if i == 0 || isWhitespace(scalars[i - 1]) || scalars[i - 1] == ":" || scalars[i - 1] == "[" || scalars[i - 1] == "{" || scalars[i - 1] == "," || scalars[i - 1] == "-" {
                        inSingle = true
                    }
                } else if c == "\"" {
                    if i == 0 || isWhitespace(scalars[i - 1]) || scalars[i - 1] == ":" || scalars[i - 1] == "[" || scalars[i - 1] == "{" || scalars[i - 1] == "," || scalars[i - 1] == "-" {
                        inDouble = true
                    }
                } else if c == "#" {
                    if i == 0 || isWhitespace(scalars[i - 1]) {
                        return trimTrailingWhitespace(Array(scalars[..<i]))
                    }
                }
            }
            return trimTrailingWhitespace(scalars)
        }

        private func findMappingColon(in scalars: [Unicode.Scalar], allowFlow: Bool) -> Int? {
            var inSingle = false
            var inDouble = false
            var escaped = false
            var bracketDepth = 0
            var braceDepth = 0
            var i = 0
            while i < scalars.count {
                let c = scalars[i]
                if inSingle {
                    if c == "'" {
                        if i + 1 < scalars.count && scalars[i + 1] == "'" {
                            i += 2
                            continue
                        }
                        inSingle = false
                    }
                    i += 1
                    continue
                }
                if inDouble {
                    if escaped {
                        escaped = false
                    } else if c == "\\" {
                        escaped = true
                    } else if c == "\"" {
                        inDouble = false
                    }
                    i += 1
                    continue
                }
                if c == "'" && i == 0 {
                    inSingle = true
                } else if c == "\"" && i == 0 {
                    inDouble = true
                } else if c == "[" {
                    bracketDepth += 1
                } else if c == "]" && bracketDepth > 0 {
                    bracketDepth -= 1
                } else if c == "{" {
                    braceDepth += 1
                } else if c == "}" && braceDepth > 0 {
                    braceDepth -= 1
                } else if c == ":" && bracketDepth == 0 && braceDepth == 0 {
                    if i + 1 == scalars.count {
                        return i
                    }
                    let next = scalars[i + 1]
                    if isWhitespace(next) || (allowFlow && (next == "," || next == "]" || next == "}")) {
                        return i
                    }
                }
                i += 1
            }
            return nil
        }

        private func trimLeadingWhitespace(_ scalars: [Unicode.Scalar]) -> [Unicode.Scalar] {
            var start = 0
            while start < scalars.count && isWhitespace(scalars[start]) {
                start += 1
            }
            return Array(scalars[start...])
        }

        private func trimTrailingWhitespace(_ scalars: [Unicode.Scalar]) -> [Unicode.Scalar] {
            var end = scalars.count
            while end > 0 && isWhitespace(scalars[end - 1]) {
                end -= 1
            }
            return Array(scalars[..<end])
        }
    }

    private struct FlowCursor {
        let scalars: [Unicode.Scalar]
        let line: Int
        var pos: Int = 0

        var isAtEnd: Bool { pos >= scalars.count }
        var current: Unicode.Scalar { scalars[pos] }

        mutating func advance() { pos += 1 }

        mutating func skipWhitespace() {
            while !isAtEnd {
                let c = scalars[pos]
                if c == " " || c == "\t" || c == "\n" {
                    pos += 1
                } else if c == "#" && (pos == 0 || scalars[pos - 1] == " " || scalars[pos - 1] == "\t" || scalars[pos - 1] == "\n") {
                    while !isAtEnd && scalars[pos] != "\n" {
                        pos += 1
                    }
                } else {
                    break
                }
            }
        }

        func isFlowSeparatorAfterColon() -> Bool {
            let nextIdx = pos + 1
            if nextIdx >= scalars.count { return true }
            let next = scalars[nextIdx]
            return next == " " || next == "\t" || next == "\n" || next == "," || next == "]" || next == "}"
        }

        mutating func readSingleQuoted(fail: (Int, String) throws -> Never) throws -> String? {
            guard !isAtEnd, current == "'" else {
                try fail(line, "预期单引号字符串。")
            }
            advance()
            var out = String.UnicodeScalarView()
            while !isAtEnd {
                let c = current
                if c == "'" {
                    if pos + 1 < scalars.count && scalars[pos + 1] == "'" {
                        out.append("'")
                        pos += 2
                        continue
                    }
                    advance()
                    return String(out)
                }
                out.append(c)
                advance()
            }
            return nil
        }

        mutating func readDoubleQuoted(fail: (Int, String) throws -> Never) throws -> String? {
            guard !isAtEnd, current == "\"" else {
                try fail(line, "预期双引号字符串。")
            }
            advance()
            var out = String.UnicodeScalarView()
            while !isAtEnd {
                let c = current
                if c == "\"" {
                    advance()
                    return String(out)
                }
                if c == "\\" {
                    advance()
                    guard !isAtEnd else { return nil }
                    let esc = current
                    advance()
                    switch esc {
                    case "\"": out.append("\"")
                    case "\\": out.append("\\")
                    case "/": out.append("/")
                    case "n": out.append("\n")
                    case "r": out.append("\r")
                    case "t": out.append("\t")
                    case "0": out.append("\0")
                    case "a": out.append("\u{07}")
                    case "b": out.append("\u{08}")
                    case "f": out.append("\u{0C}")
                    case "v": out.append("\u{0B}")
                    case "e": out.append("\u{1B}")
                    case " ": out.append(" ")
                    case "\n":
                        while !isAtEnd && (current == " " || current == "\t") {
                            advance()
                        }
                    case "x":
                        out.append(try readHexEscape(length: 2, fail: fail))
                    case "u":
                        out.append(try readHexEscape(length: 4, fail: fail))
                    case "U":
                        out.append(try readHexEscape(length: 8, fail: fail))
                    default:
                        try fail(line, "双引号字符串包含不支持的转义序列。")
                    }
                    continue
                }
                out.append(c)
                advance()
            }
            return nil
        }

        private mutating func readHexEscape(length: Int, fail: (Int, String) throws -> Never) throws -> Unicode.Scalar {
            guard pos + length <= scalars.count else {
                try fail(line, "Unicode 转义序列不完整。")
            }
            let slice = scalars[pos..<(pos + length)]
            guard slice.allSatisfy(isHexDigit),
                  let code = UInt32(String(String.UnicodeScalarView(slice)), radix: 16),
                  let scalar = Unicode.Scalar(code) else {
                try fail(line, "Unicode 转义序列无效。")
            }
            pos += length
            return scalar
        }
    }

    private static func isHexDigit(_ s: Unicode.Scalar) -> Bool {
        (s.value >= 0x30 && s.value <= 0x39)
            || (s.value >= 0x41 && s.value <= 0x46)
            || (s.value >= 0x61 && s.value <= 0x66)
    }
}
