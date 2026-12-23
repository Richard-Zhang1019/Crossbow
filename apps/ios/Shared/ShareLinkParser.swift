import Foundation

/// Strict, all-or-nothing parser for share-link URI lists and Base64 subscriptions.
/// Never echoes raw URIs, hostnames, tokens, or passwords in error messages.
enum ShareLinkParser {
    private static let maxNodes = 4096

    static func looksLikeShareLinkList(_ text: String) -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let firstLine = trimmed.split(whereSeparator: { $0.isNewline }).first else { return false }
        let line = firstLine.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let range = line.range(of: "://") else { return false }
        let scheme = line[..<range.lowerBound]
        guard let first = scheme.unicodeScalars.first,
              (first.value >= 0x41 && first.value <= 0x5A) || (first.value >= 0x61 && first.value <= 0x7A) else {
            return false
        }
        return scheme.unicodeScalars.allSatisfy { s in
            (s.value >= 0x41 && s.value <= 0x5A)
                || (s.value >= 0x61 && s.value <= 0x7A)
                || (s.value >= 0x30 && s.value <= 0x39)
                || s == "+" || s == "-" || s == "."
        }
    }

    static func parseShareLinks(_ text: String) throws -> YAMLValue {
        try parseList(text, formatLabel: "分享链接")
    }

    static func decodeBase64UTF8(_ raw: String) -> String? {
        let compact = raw.filter { !$0.isASCII || !($0 == " " || $0 == "\t" || $0 == "\r" || $0 == "\n") }
        guard !compact.isEmpty else { return nil }
        // Normalize URL-safe alphabet and padding strictly.
        let standard = compact
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        let remainder = standard.count % 4
        if remainder == 1 { return nil }
        let padded = remainder == 0 ? standard : standard + String(repeating: "=", count: 4 - remainder)
        guard let data = Data(base64Encoded: padded),
              let decoded = String(data: data, encoding: .utf8) else {
            return nil
        }
        return decoded
    }

    static func decodeBase64URLBytes(_ raw: String) -> Data? {
        let standard = raw
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        let remainder = standard.count % 4
        if remainder == 1 { return nil }
        let padded = remainder == 0 ? standard : standard + String(repeating: "=", count: 4 - remainder)
        return Data(base64Encoded: padded)
    }

    static func encodeBase64URLNoPad(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    static func parseBase64(_ text: String) throws -> YAMLValue {
        guard let decoded = decodeBase64UTF8(text) else {
            throw bad("无效 Base64 编码或非 UTF-8 内容")
        }
        return try parseList(decoded, formatLabel: "Base64")
    }

    private static func bad(_ reason: String) -> ConfigurationError {
        ConfigurationError(message: "分享订阅：\(reason)（支持 ss/vmess/trojan/vless/hy2/tuic；不支持的参数不会被忽略）。")
    }

    private static func parseList(_ list: String, formatLabel: String) throws -> YAMLValue {
        var nodes: [YAMLValue] = []
        var usedNames: Set<String> = []
        let lines = list.split(separator: "\n", omittingEmptySubsequences: false)
        for (idx, rawLine) in lines.enumerated() {
            let line = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            if line.isEmpty { continue }
            if nodes.count >= maxNodes {
                throw bad("节点数量超过 \(maxNodes)")
            }
            var node: [String: YAMLValue]
            do {
                node = try parseURI(line)
            } catch let error as ConfigurationError {
                throw ConfigurationError(message: "\(formatLabel) 第 \(idx + 1) 行解析失败：\(error.message)")
            }
            let baseName = node["name"]?.stringValue.flatMap { $0.isEmpty ? nil : $0 } ?? "Node"
            var uniqueName = baseName
            var suffix = 2
            while uniqueName == "DIRECT" || uniqueName == "REJECT" || uniqueName == "节点选择" || usedNames.contains(uniqueName) {
                uniqueName = "\(baseName) (\(suffix))"
                suffix += 1
            }
            usedNames.insert(uniqueName)
            node["name"] = .string(uniqueName)
            nodes.append(.object(node))
        }
        guard !nodes.isEmpty else {
            throw bad("列表没有节点")
        }
        let names = nodes.compactMap { $0["name"] }
        let group: YAMLValue = .object([
            "name": .string("节点选择"),
            "type": .string("select"),
            "proxies": .array(names)
        ])
        return .object([
            "proxies": .array(nodes),
            "proxy-groups": .array([group]),
            "rules": .array([.string("MATCH,节点选择")])
        ])
    }

    static func strictPercentDecode(_ input: String) throws -> String {
        let bytes = Array(input.utf8)
        var out: [UInt8] = []
        out.reserveCapacity(bytes.count)
        var i = 0
        while i < bytes.count {
            let b = bytes[i]
            if b == 0x25 { // '%'
                guard i + 2 < bytes.count,
                      let hi = hexValue(bytes[i + 1]),
                      let lo = hexValue(bytes[i + 2]) else {
                    throw bad("无效 URL 转义")
                }
                out.append((hi << 4) | lo)
                i += 3
            } else {
                out.append(b)
                i += 1
            }
        }
        guard let decoded = String(bytes: out, encoding: .utf8) else {
            throw bad("无效 UTF-8 转义")
        }
        return decoded
    }

    private static func hexValue(_ byte: UInt8) -> UInt8? {
        switch byte {
        case 0x30...0x39: return byte - 0x30
        case 0x41...0x46: return byte - 0x41 + 10
        case 0x61...0x66: return byte - 0x61 + 10
        default: return nil
        }
    }

    private static func isValidUUID(_ s: String) -> Bool {
        if s.count == 36 {
            let bytes = Array(s.utf8)
            for idx in [8, 13, 18, 23] {
                if bytes[idx] != 0x2D { return false }
            }
        } else if s.count != 32 {
            return false
        }
        let hex = s.replacingOccurrences(of: "-", with: "")
        return hex.count == 32 && hex.utf8.allSatisfy { hexValue($0) != nil }
    }

    private struct ParsedURI {
        let user: String
        let password: String?
        let host: String
        let port: Int?
        let path: String
        let query: String?
        let fragment: String?
    }

    private static func splitURI(_ raw: String, defaultPort: Int?) throws -> ParsedURI {
        let (beforeFrag, fragment): (String, String?)
        if let hashIdx = raw.firstIndex(of: "#") {
            beforeFrag = String(raw[..<hashIdx])
            fragment = String(raw[raw.index(after: hashIdx)...])
        } else {
            beforeFrag = raw
            fragment = nil
        }

        let (beforeQuery, query): (String, String?)
        if let qIdx = beforeFrag.firstIndex(of: "?") {
            beforeQuery = String(beforeFrag[..<qIdx])
            query = String(beforeFrag[beforeFrag.index(after: qIdx)...])
        } else {
            beforeQuery = beforeFrag
            query = nil
        }

        let authority: String
        let path: String
        if let slashIdx = beforeQuery.firstIndex(of: "/") {
            authority = String(beforeQuery[..<slashIdx])
            path = String(beforeQuery[slashIdx...])
        } else {
            authority = beforeQuery
            path = ""
        }

        let userinfo: String
        let hostPort: String
        if let atIdx = authority.lastIndex(of: "@") {
            userinfo = String(authority[..<atIdx])
            hostPort = String(authority[authority.index(after: atIdx)...])
        } else {
            userinfo = ""
            hostPort = authority
        }

        let user: String
        let password: String?
        if let colonIdx = userinfo.firstIndex(of: ":") {
            user = String(userinfo[..<colonIdx])
            password = String(userinfo[userinfo.index(after: colonIdx)...])
        } else {
            user = userinfo
            password = nil
        }

        let (host, port) = try parseHostPort(hostPort, defaultPort: defaultPort)
        return ParsedURI(user: user, password: password, host: host, port: port, path: path, query: query, fragment: fragment)
    }

    private static func parseHostPort(_ hostPort: String, defaultPort: Int?) throws -> (String, Int) {
        guard !hostPort.isEmpty else {
            throw bad("缺少服务器地址")
        }
        let host: String
        let portString: String?
        if hostPort.hasPrefix("[") {
            guard let closeIdx = hostPort.firstIndex(of: "]") else {
                throw bad("IPv6 地址格式无效")
            }
            host = String(hostPort[hostPort.index(after: hostPort.startIndex)..<closeIdx])
            let after = hostPort[hostPort.index(after: closeIdx)...]
            if after.isEmpty {
                portString = nil
            } else if after.hasPrefix(":") {
                portString = String(after.dropFirst())
            } else {
                throw bad("URI 结构无效")
            }
        } else if let colonIdx = hostPort.lastIndex(of: ":") {
            host = String(hostPort[..<colonIdx])
            portString = String(hostPort[hostPort.index(after: colonIdx)...])
        } else {
            host = hostPort
            portString = nil
        }
        guard !host.isEmpty else {
            throw bad("缺少服务器地址")
        }
        if let portString {
            guard !portString.isEmpty,
                  let port = Int(portString),
                  port > 0 && port <= 65535 else {
                throw bad("缺少端口或端口无效")
            }
            return (host, port)
        }
        guard let defaultPort else {
            throw bad("缺少端口或端口无效")
        }
        return (host, defaultPort)
    }

    private static func parseQuery(_ raw: String?, allowedKeys: Set<String>) throws -> [String: String] {
        guard let raw, !raw.isEmpty else { return [:] }
        var params: [String: String] = [:]
        for pair in raw.split(separator: "&", omittingEmptySubsequences: true) {
            let text = String(pair)
            let (rawKey, rawVal): (String, String)
            if let eq = text.firstIndex(of: "=") {
                rawKey = String(text[..<eq])
                rawVal = String(text[text.index(after: eq)...])
            } else {
                rawKey = text
                rawVal = ""
            }
            let key = try strictPercentDecode(rawKey.replacingOccurrences(of: "+", with: " "))
            let value = try strictPercentDecode(rawVal.replacingOccurrences(of: "+", with: " "))
            guard allowedKeys.contains(key) else {
                let safeName: String
                switch key {
                case "type", "zero_rtt", "pinSHA256", "spx", "plugin", "plugin-opts":
                    safeName = key
                default:
                    safeName = "未知查询参数"
                }
                throw bad("该协议参数 \(safeName) 暂不支持")
            }
            if params.updateValue(value, forKey: key) != nil {
                throw bad("重复的 URI 查询参数")
            }
        }
        return params
    }

    private static func parseBoolParam(_ value: String) throws -> Bool {
        switch value {
        case "1", "true": return true
        case "0", "false": return false
        default: throw bad("证书校验参数无效")
        }
    }

    private static func parseURI(_ line: String) throws -> [String: YAMLValue] {
        guard let range = line.range(of: "://") else {
            throw bad("节点不是分享链接")
        }
        let scheme = String(line[..<range.lowerBound]).lowercased()
        let raw = String(line[range.upperBound...])

        if scheme == "vmess" {
            return try parseVMess(raw)
        }
        guard ["ss", "trojan", "vless", "hy2", "hysteria2", "tuic"].contains(scheme) else {
            throw bad("未支持的 URI 协议；当前支持 ss/vmess/trojan/vless/hy2(hysteria2)/tuic")
        }
        if scheme == "ss" {
            return try parseSS(raw)
        }

        let defaultPort: Int? = (scheme == "hy2" || scheme == "hysteria2") ? 443 : nil
        let uri = try splitURI(raw, defaultPort: defaultPort)
        guard uri.path.isEmpty || uri.path == "/" else {
            throw bad("URI 路径未通过 path 查询参数指定")
        }
        guard let port = uri.port else {
            throw bad("缺少端口或端口无效")
        }

        let allowedKeys: Set<String>
        switch scheme {
        case "hy2", "hysteria2":
            allowedKeys = ["sni", "insecure", "allowInsecure", "skip-cert-verify", "obfs", "obfs-password", "mport", "alpn", "pinSHA256"]
        case "tuic":
            allowedKeys = ["sni", "alpn", "congestion_control", "udp_relay_mode", "insecure", "allow_insecure", "allowInsecure"]
        case "vless":
            allowedKeys = ["type", "security", "sni", "peer", "host", "path", "serviceName", "encryption", "flow", "allowInsecure", "skip-cert-verify", "pbk", "sid", "spx", "fp", "alpn", "packetEncoding"]
        default: // trojan
            allowedKeys = ["type", "security", "sni", "peer", "host", "path", "serviceName", "allowInsecure", "skip-cert-verify", "fp", "alpn", "encryption", "flow"]
        }

        let params = try parseQuery(uri.query, allowedKeys: allowedKeys)
        let name = try strictPercentDecode(uri.fragment ?? scheme)
        var node: [String: YAMLValue] = [
            "name": .string(name),
            "type": .string(scheme == "hy2" ? "hysteria2" : scheme),
            "server": .string(uri.host),
            "port": .int(Int64(port))
        ]

        if scheme == "hy2" || scheme == "hysteria2" {
            let user = try strictPercentDecode(uri.user)
            let password: String
            if let rawPass = uri.password {
                password = "\(user):\(try strictPercentDecode(rawPass))"
            } else {
                password = user
            }
            guard !password.isEmpty else { throw bad("hy2 缺少认证密码") }
            node["password"] = .string(password)
            if let sni = params["sni"], !sni.isEmpty {
                node["sni"] = .string(sni)
            }
            if let insecure = try resolveInsecureAlias(params, keys: ["insecure", "allowInsecure", "skip-cert-verify"]) {
                node["skip-cert-verify"] = .bool(insecure)
            }
            if let alpn = try parseALPNParam(params["alpn"]) {
                node["alpn"] = .array(alpn.map(YAMLValue.string))
            }
            if let mport = params["mport"], !mport.isEmpty {
                node["ports"] = .string(mport)
            }
            let obfs = params["obfs"] ?? ""
            let obfsPass = params["obfs-password"] ?? ""
            switch obfs {
            case "":
                guard obfsPass.isEmpty else { throw bad("hy2 obfs-password 需要 obfs=salamander") }
            case "salamander":
                guard !obfsPass.isEmpty else { throw bad("hy2 obfs=salamander 缺少 obfs-password") }
                node["obfs"] = .string("salamander")
                node["obfs-password"] = .string(obfsPass)
            default:
                throw bad("hy2 obfs 暂不支持")
            }
            if params["pinSHA256"] != nil {
                throw bad("hy2 pinSHA256（证书指纹固定）暂不支持")
            }
            return node
        }

        if scheme == "tuic" {
            let decodedUser = try strictPercentDecode(uri.user)
            let id: String
            let password: String
            if let rawPass = uri.password {
                id = decodedUser
                password = try strictPercentDecode(rawPass)
            } else if let colonIdx = decodedUser.firstIndex(of: ":") {
                id = String(decodedUser[..<colonIdx])
                password = String(decodedUser[decodedUser.index(after: colonIdx)...])
            } else {
                throw bad("tuic 缺少 password")
            }
            guard isValidUUID(id) else { throw bad("tuic UUID 无效") }
            guard !password.isEmpty else { throw bad("tuic 密码不能为空") }
            node["uuid"] = .string(id)
            node["password"] = .string(password)
            if let sni = params["sni"], !sni.isEmpty {
                node["sni"] = .string(sni)
            }
            if let cc = params["congestion_control"], !cc.isEmpty {
                guard ["bbr", "cubic", "new_reno"].contains(cc) else {
                    throw bad("tuic congestion_control 暂不支持")
                }
                node["congestion-controller"] = .string(cc)
            }
            if let mode = params["udp_relay_mode"], !mode.isEmpty {
                guard ["native", "quic"].contains(mode) else {
                    throw bad("tuic udp_relay_mode 暂不支持")
                }
                node["udp-relay-mode"] = .string(mode)
            }
            if let alpn = try parseALPNParam(params["alpn"]) {
                node["alpn"] = .array(alpn.map(YAMLValue.string))
            }
            if let insecure = try resolveInsecureAlias(params, keys: ["insecure", "allow_insecure", "allowInsecure"]) {
                node["skip-cert-verify"] = .bool(insecure)
            }
            return node
        }

        // VLESS & Trojan
        if let sni = params["sni"], let peer = params["peer"], sni != peer {
            throw bad("URI 别名参数互相冲突")
        }
        let insecure = try resolveInsecureAlias(params, keys: ["allowInsecure", "skip-cert-verify"])

        if scheme == "trojan" {
            if params["encryption"] != nil || params["flow"] != nil {
                throw bad("trojan 不支持 encryption/flow 参数")
            }
            if uri.password != nil {
                throw bad("trojan 密码中的冒号需要 URL 转义")
            }
            let password = try strictPercentDecode(uri.user)
            guard !password.isEmpty else { throw bad("trojan 缺少密码") }
            node["password"] = .string(password)
            let security = params["security"] ?? ""
            guard security.isEmpty || security == "tls" else {
                throw bad("trojan 仅支持 TLS")
            }
            node["tls"] = .bool(true)
        } else { // vless
            let id = try strictPercentDecode(uri.user)
            guard isValidUUID(id), uri.password == nil else {
                throw bad("vless UUID 无效")
            }
            let encryption = params["encryption"] ?? ""
            guard encryption.isEmpty || encryption == "none" else {
                throw bad("vless encryption 暂不支持")
            }
            node["uuid"] = .string(id)

            let security = params["security"] ?? ""
            let flow = params["flow"] ?? ""
            let type = params["type"] ?? ""

            if security != "reality" && (params["pbk"] != nil || params["sid"] != nil || params["spx"] != nil) {
                throw bad("pbk/sid/spx 仅支持 REALITY")
            }
            if security != "tls" && security != "reality" && (!flow.isEmpty || params["fp"] != nil) {
                throw bad("vless flow/fp 需要 TLS 或 REALITY")
            }
            if !flow.isEmpty && !(type.isEmpty || type == "tcp") {
                throw bad("vless vision 仅支持 TCP 传输")
            }
            if !flow.isEmpty {
                guard flow == "xtls-rprx-vision" else {
                    throw bad("vless flow 暂不支持")
                }
                node["flow"] = .string(flow)
            }
            if let packetEncoding = params["packetEncoding"], !packetEncoding.isEmpty {
                guard ["xudp", "packetaddr"].contains(packetEncoding) else {
                    throw bad("vless packetEncoding 暂不支持")
                }
                node["packet-encoding"] = .string(packetEncoding)
            }
            switch security {
            case "", "none":
                node["tls"] = .bool(false)
            case "tls":
                node["tls"] = .bool(true)
            case "reality":
                let pbk = params["pbk"] ?? ""
                guard !pbk.isEmpty else { throw bad("vless REALITY 缺少 pbk（public-key）") }
                guard (params["spx"] ?? "").isEmpty else { throw bad("vless REALITY spx 参数暂不支持") }
                guard let keyData = decodeBase64URLBytes(pbk), keyData.count == 32 else {
                    throw bad("vless REALITY pbk 无效")
                }
                let sid = params["sid"] ?? ""
                if sid.count > 16 || sid.count % 2 != 0 || !sid.utf8.allSatisfy({ hexValue($0) != nil }) {
                    throw bad("vless REALITY sid 无效")
                }
                node["tls"] = .bool(true)
                var reality: [String: YAMLValue] = ["public-key": .string(encodeBase64URLNoPad(keyData))]
                if !sid.isEmpty {
                    reality["short-id"] = .string(sid)
                }
                node["reality-opts"] = .object(reality)
            default:
                throw bad("security 暂不支持（REALITY 仅 vless），不会降级为明文")
            }
        }

        if let fp = params["fp"], !fp.isEmpty {
            node["client-fingerprint"] = .string(fp)
        }
        if let alpn = try parseALPNParam(params["alpn"]) {
            node["alpn"] = .array(alpn.map(YAMLValue.string))
        }
        let sni = (params["sni"]?.isEmpty == false ? params["sni"] : params["peer"]) ?? ""
        if !sni.isEmpty {
            node["sni"] = .string(sni)
            node["servername"] = .string(sni)
        }
        if let insecure {
            node["skip-cert-verify"] = .bool(insecure)
        }
        let type = params["type"] ?? ""
        if type != "grpc" && !(params["serviceName"] ?? "").isEmpty {
            throw bad("serviceName 仅支持 gRPC")
        }
        if type == "grpc" && (!(params["host"] ?? "").isEmpty || !(params["path"] ?? "").isEmpty) {
            throw bad("gRPC Host/path 暂不支持，请使用 serviceName")
        }
        let path = type == "grpc" ? (params["serviceName"] ?? "") : (params["path"] ?? "")
        let host = params["host"] ?? ""
        try applyTransport(&node, network: type, path: path, host: host)
        return node
    }

    private static func parseSS(_ raw: String) throws -> [String: YAMLValue] {
        let beforeFrag = raw.split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? raw
        if !beforeFrag.contains("@") {
            // Legacy SS: base64(method:password@host:port)#name
            let (head, fragment): (String, String?)
            if let hashIdx = raw.firstIndex(of: "#") {
                head = String(raw[..<hashIdx])
                fragment = String(raw[raw.index(after: hashIdx)...])
            } else {
                head = raw
                fragment = nil
            }
            let (encoded, query): (String, String?)
            if let qIdx = head.firstIndex(of: "?") {
                encoded = String(head[..<qIdx])
                query = String(head[head.index(after: qIdx)...])
            } else {
                encoded = head
                query = nil
            }
            if let query, !query.isEmpty {
                throw bad("ss 插件/传输参数暂不支持")
            }
            guard let decoded = decodeBase64UTF8(encoded) else {
                throw bad("无效 Base64 编码或非 UTF-8 内容")
            }
            guard let atIdx = decoded.lastIndex(of: "@") else {
                throw bad("URI 结构无效")
            }
            let userinfo = String(decoded[..<atIdx])
            let hostPort = String(decoded[decoded.index(after: atIdx)...])
            guard let colonIdx = userinfo.firstIndex(of: ":") else {
                throw bad("ss 缺少加密方法或密码")
            }
            let cipher = String(userinfo[..<colonIdx])
            let password = String(userinfo[userinfo.index(after: colonIdx)...])
            guard !cipher.isEmpty && !password.isEmpty else {
                throw bad("ss 缺少加密方法或密码")
            }
            guard !hostPort.contains("?"), !hostPort.contains("#") else {
                throw bad("URI 结构无效")
            }
            let (serverPart, pathPart): (String, String)
            if let slashIdx = hostPort.firstIndex(of: "/") {
                serverPart = String(hostPort[..<slashIdx])
                pathPart = String(hostPort[slashIdx...])
            } else {
                serverPart = hostPort
                pathPart = ""
            }
            guard pathPart.isEmpty || pathPart == "/" else {
                throw bad("URI 路径未通过 path 查询参数指定")
            }
            let (host, port) = try parseHostPort(serverPart, defaultPort: nil)
            let name = try strictPercentDecode(fragment ?? "ss")
            return [
                "name": .string(name),
                "type": .string("ss"),
                "server": .string(host),
                "port": .int(Int64(port)),
                "cipher": .string(cipher),
                "password": .string(password)
            ]
        }

        // SIP002 or plain method:password@host:port
        let uri = try splitURI(raw, defaultPort: nil)
        guard uri.path.isEmpty || uri.path == "/" else {
            throw bad("URI 路径未通过 path 查询参数指定")
        }
        guard (uri.query ?? "").isEmpty else {
            throw bad("ss 插件/传输参数暂不支持")
        }
        guard let port = uri.port else {
            throw bad("缺少端口或端口无效")
        }
        let auth: String
        if let rawPass = uri.password {
            auth = "\(try strictPercentDecode(uri.user)):\(try strictPercentDecode(rawPass))"
        } else {
            let decodedUser = try strictPercentDecode(uri.user)
            guard let decoded = decodeBase64UTF8(decodedUser) else {
                throw bad("无效 Base64 编码或非 UTF-8 内容")
            }
            auth = decoded
        }
        guard let colonIdx = auth.firstIndex(of: ":") else {
            throw bad("ss 缺少加密方法或密码")
        }
        let cipher = String(auth[..<colonIdx])
        let password = String(auth[auth.index(after: colonIdx)...])
        guard !cipher.isEmpty && !password.isEmpty else {
            throw bad("ss 缺少加密方法或密码")
        }
        let name = try strictPercentDecode(uri.fragment ?? "ss")
        return [
            "name": .string(name),
            "type": .string("ss"),
            "server": .string(uri.host),
            "port": .int(Int64(port)),
            "cipher": .string(cipher),
            "password": .string(password)
        ]
    }

    private static func parseVMess(_ raw: String) throws -> [String: YAMLValue] {
        let body = raw.split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? raw
        guard let jsonText = decodeBase64UTF8(body),
              let data = jsonText.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw bad("vmess Base64 不是有效 JSON 对象")
        }
        let allowed: Set<String> = ["v", "ps", "add", "port", "id", "aid", "scy", "net", "type", "host", "path", "tls", "sni", "allowInsecure", "udp", "fp", "alpn"]
        for key in obj.keys where !allowed.contains(key) {
            throw bad("vmess 含暂不支持的扩展字段")
        }
        for key in ["ps", "scy", "net", "type", "host", "path", "tls", "sni", "fp", "alpn"] {
            if let v = obj[key], !(v is String) {
                throw bad("vmess 文本字段类型错误")
            }
        }
        guard let id = obj["id"] as? String, !id.isEmpty, isValidUUID(id) else {
            throw bad("vmess UUID 无效")
        }
        guard let server = obj["add"] as? String, !server.isEmpty else {
            throw bad("vmess 缺少字段 add")
        }
        let port: Int
        if let intPort = obj["port"] as? Int {
            port = intPort
        } else if let strPort = obj["port"] as? String, let parsed = Int(strPort) {
            port = parsed
        } else {
            throw bad("vmess 端口无效")
        }
        guard port > 0 && port <= 65535 else {
            throw bad("vmess 端口无效")
        }
        let header = obj["type"] as? String ?? ""
        guard header.isEmpty || header == "none" else {
            throw bad("vmess 传输伪装 type 暂不支持")
        }
        let aid: Int64
        if obj["aid"] == nil {
            aid = 0
        } else if let num = obj["aid"] as? Int64 {
            aid = num
        } else if let num = obj["aid"] as? Int {
            aid = Int64(num)
        } else if let str = obj["aid"] as? String {
            let trimmed = str.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty { aid = 0 }
            else if let parsed = Int64(trimmed) { aid = parsed }
            else { throw bad("vmess alterId 无效") }
        } else {
            throw bad("vmess alterId 无效")
        }
        let tls = obj["tls"] as? String ?? ""
        guard tls.isEmpty || tls == "none" || tls == "tls" else {
            throw bad("vmess TLS 类型暂不支持")
        }
        let cipher = (obj["scy"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
        let finalCipher = (cipher?.isEmpty == false) ? cipher! : "auto"
        let name = (obj["ps"] as? String) ?? "VMess"

        var node: [String: YAMLValue] = [
            "name": .string(name),
            "type": .string("vmess"),
            "server": .string(server),
            "port": .int(Int64(port)),
            "uuid": .string(id),
            "alterId": .int(aid),
            "cipher": .string(finalCipher),
            "tls": .bool(tls == "tls")
        ]
        for (src, dst) in [("allowInsecure", "skip-cert-verify"), ("udp", "udp")] {
            if let rawVal = obj[src] {
                let boolVal: Bool
                if let b = rawVal as? Bool {
                    boolVal = b
                } else if let s = rawVal as? String, (s == "1" || s == "true") {
                    boolVal = true
                } else if let s = rawVal as? String, (s == "0" || s == "false") {
                    boolVal = false
                } else if let n = rawVal as? Int, n == 1 || n == 0 {
                    boolVal = (n == 1)
                } else {
                    throw bad("vmess 布尔字段类型错误")
                }
                node[dst] = .bool(boolVal)
            }
        }
        if let sni = obj["sni"] as? String, !sni.isEmpty {
            node["servername"] = .string(sni)
        }
        if let fp = obj["fp"] as? String, !fp.isEmpty {
            node["client-fingerprint"] = .string(fp)
        }
        if let alpn = try parseALPNParam(obj["alpn"] as? String) {
            node["alpn"] = .array(alpn.map(YAMLValue.string))
        }
        let net = obj["net"] as? String ?? "tcp"
        let host = obj["host"] as? String ?? ""
        let path = obj["path"] as? String ?? ""
        if net == "grpc" && !host.isEmpty {
            throw bad("vmess gRPC Host 暂不支持")
        }
        try applyTransport(&node, network: net, path: path, host: host)
        return node
    }

    private static func resolveInsecureAlias(_ params: [String: String], keys: [String]) throws -> Bool? {
        var resolved: Bool?
        for key in keys {
            guard let raw = params[key], !raw.isEmpty else { continue }
            let val = try parseBoolParam(raw)
            if let prev = resolved, prev != val {
                throw bad("URI 证书校验别名参数互相冲突")
            }
            resolved = val
        }
        return resolved
    }

    private static func parseALPNParam(_ raw: String?) throws -> [String]? {
        guard let raw, !raw.isEmpty else { return nil }
        let items = raw.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        guard !items.isEmpty else { throw bad("alpn 参数为空") }
        return items
    }

    private static func applyTransport(_ node: inout [String: YAMLValue], network: String, path: String, host: String) throws {
        switch network {
        case "", "tcp":
            guard path.isEmpty && host.isEmpty else {
                throw bad("TCP 携带未支持的 Host/path 伪装")
            }
        case "ws":
            node["network"] = .string("ws")
            var opts: [String: YAMLValue] = ["path": .string(path.isEmpty ? "/" : path)]
            if !host.isEmpty {
                opts["headers"] = .object(["Host": .string(host)])
            }
            node["ws-opts"] = .object(opts)
        case "grpc":
            node["network"] = .string("grpc")
            node["grpc-opts"] = .object(["grpc-service-name": .string(path)])
        default:
            throw bad("传输类型暂不支持")
        }
    }
}
