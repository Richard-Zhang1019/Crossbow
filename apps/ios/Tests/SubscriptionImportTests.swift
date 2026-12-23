import XCTest
@testable import CrossbowMobileShared

final class SubscriptionImportTests: XCTestCase {
    private let sampleUUID = "00000000-0000-4000-8000-000000000001"
    private let samplePBK = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"

    // MARK: - YAML Parser

    func testYAMLParserHandlesClashStructuresAndEdgeCases() throws {
        let yaml = """
        \u{FEFF}---
        # Top comment
        mixed-port: 7890 # trailing comment
        allow-lan: false
        defaults: &base_node
          server: example.com
          port: 443
          tls: true
        proxies:
        - name: "🇭🇰 香港 01"
          type: vless
          <<: *base_node
          uuid: "\(sampleUUID)"
          servername: 'sni.example.com'
          note: "line1\\nline2\\t\\"ok\\""
          url_with_hash: https://example.com/a#b # comment
          short_id: 01234567
          ws-opts: {path: /ws, headers: {Host: ws.example.com}}
        - name: "Plain:Node"
          type: ss
          server: ss.example.com
          port: 8388
          cipher: aes-128-gcm
          password: 'it''s#pw'
        proxy-groups:
          - name: 节点选择
            type: select
            proxies:
              - "🇭🇰 香港 01"
              - "Plain:Node"
        rules:
          - DOMAIN-SUFFIX,example.com,节点选择
          - MATCH,节点选择
        ...
        """
        let doc = try YAMLParser.parse(yaml)
        XCTAssertEqual(doc["mixed-port"]?.intValue, 7890)
        XCTAssertEqual(doc["allow-lan"]?.boolValue, false)

        let proxies = try XCTUnwrap(doc["proxies"]?.arrayValue)
        XCTAssertEqual(proxies.count, 2)
        let first = proxies[0]
        XCTAssertEqual(first["server"]?.stringValue, "example.com")
        XCTAssertEqual(first["port"]?.intValue, 443)
        XCTAssertEqual(first["tls"]?.boolValue, true)
        XCTAssertEqual(first["note"]?.stringValue, "line1\nline2\t\"ok\"")
        XCTAssertEqual(first["url_with_hash"]?.stringValue, "https://example.com/a#b")
        // Leading-zero multi-digit token must stay a string to preserve leading zeros.
        XCTAssertEqual(first["short_id"]?.stringValue, "01234567")
        XCTAssertEqual(first["ws-opts"]?["headers"]?["Host"]?.stringValue, "ws.example.com")

        let second = proxies[1]
        XCTAssertEqual(second["name"]?.stringValue, "Plain:Node")
        XCTAssertEqual(second["password"]?.stringValue, "it's#pw")
    }

    func testYAMLParserRejectsAliasBombAndCycle() {
        let bomb = """
        a: &a [x, x, x, x, x, x, x, x, x, x]
        b: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a, *a]
        c: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b, *b]
        d: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c, *c]
        e: &e [*d, *d, *d, *d, *d, *d, *d, *d, *d, *d]
        f: &f [*e, *e, *e, *e, *e, *e, *e, *e, *e, *e]
        """
        XCTAssertThrowsError(try YAMLParser.parse(bomb))

        let badTab = "\tproxies:\n\t  - name: a\n"
        XCTAssertThrowsError(try YAMLParser.parse(badTab))
    }

    func testYAMLParserHandlesBlockScalarsAndMultilineFlow() throws {
        let yaml = """
        literal: |
          line1
          line2
        folded: >-
          hello
          world
        items: [
          "one",
          "two",
        ]
        """
        let doc = try YAMLParser.parse(yaml)
        XCTAssertEqual(doc["literal"]?.stringValue, "line1\nline2\n")
        XCTAssertEqual(doc["folded"]?.stringValue, "hello world")
        XCTAssertEqual(doc["items"]?.arrayValue?.compactMap(\.stringValue), ["one", "two"])
    }

    // MARK: - Share Links & Base64

    func testShareLinksConvertHy2VLESSRealityTrojanSSVMessTUIC() throws {
        let vmessJSON = #"{"v":"2","ps":"VMess-WS","add":"vm.example.com","port":"443","id":"00000000-0000-4000-8000-000000000001","aid":"0","scy":"auto","net":"ws","type":"none","host":"cdn.example.com","path":"/vm","tls":"tls","sni":"sni.example.com","fp":"chrome"}"#
        let vmessB64 = Data(vmessJSON.utf8).base64EncodedString()
        let ssAuth = Data("aes-128-gcm:ss-pass".utf8).base64EncodedString()
        let legacySS = Data("aes-256-gcm:p#w?x@y:z@ss2.example.com:8388".utf8).base64EncodedString()

        let list = [
            "hy2://user%3Ap%40ss@hy2.example.com?sni=hy2.sni.example&obfs=salamander&obfs-password=obfs%2Bpw&mport=20000-30000&alpn=h3#Hy2-Demo",
            "vless://\(sampleUUID)@vless.example.com:443?security=reality&flow=xtls-rprx-vision&sni=reality.example&fp=chrome&pbk=\(samplePBK)%3D&sid=01ab#VLESS-Reality",
            "vless://\(sampleUUID)@ws.example.com:443?type=ws&security=tls&sni=ws.example.com&host=cdn.ws.example&path=%2Fvless#VLESS-WS",
            "vless://\(sampleUUID)@grpc.example.com:443?type=grpc&security=tls&sni=grpc.example.com&serviceName=gun#VLESS-gRPC",
            "trojan://tr%2Bpw@trojan.example.com:443?sni=trojan.example.com&fp=safari#Trojan-Demo",
            "ss://\(ssAuth)@ss1.example.com:8388#SS-SIP002",
            "ss://\(legacySS)#SS-Legacy",
            "vmess://\(vmessB64)",
            // v2rayN fixture (synthetic)
            "tuic://\(sampleUUID)%3Atest%3Ap%40ss@[2001:db8::1]:8443?sni=server.example&alpn=h3&congestion_control=bbr#TUIC-v2rayN",
            // NekoBox fixture (synthetic)
            "tuic://\(sampleUUID):test%3Ap%40ss@node.example:8443?congestion_control=bbr&udp_relay_mode=native&sni=server.example&alpn=h3&allow_insecure=1#TUIC-NekoBox"
        ].joined(separator: "\n")

        let snapshot = try ConfigurationSnapshot(name: "share-sub", data: Data(list.utf8))
        XCTAssertEqual(snapshot.sourceFormat, .shareLinks)
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
        let outbounds = try XCTUnwrap(obj["outbounds"] as? [[String: Any]])
        let byTag = Dictionary(uniqueKeysWithValues: outbounds.compactMap { o -> (String, [String: Any])? in
            guard let tag = o["tag"] as? String else { return nil }
            return (tag, o)
        })

        let hy2 = try XCTUnwrap(byTag["Hy2-Demo"])
        XCTAssertEqual(hy2["type"] as? String, "hysteria2")
        XCTAssertEqual(hy2["password"] as? String, "user:p@ss")
        XCTAssertEqual(hy2["server_ports"] as? [String], ["20000:30000"])
        XCTAssertNil(hy2["server_port"])
        XCTAssertEqual((hy2["obfs"] as? [String: Any])?["type"] as? String, "salamander")
        XCTAssertEqual((hy2["obfs"] as? [String: Any])?["password"] as? String, "obfs+pw")

        let vless = try XCTUnwrap(byTag["VLESS-Reality"])
        XCTAssertEqual(vless["flow"] as? String, "xtls-rprx-vision")
        let reality = try XCTUnwrap((vless["tls"] as? [String: Any])?["reality"] as? [String: Any])
        XCTAssertEqual(reality["public_key"] as? String, samplePBK)
        XCTAssertEqual(reality["short_id"] as? String, "01ab")
        XCTAssertEqual(((vless["tls"] as? [String: Any])?["utls"] as? [String: Any])?["fingerprint"] as? String, "chrome")

        let vlessWS = try XCTUnwrap(byTag["VLESS-WS"])
        XCTAssertEqual((vlessWS["transport"] as? [String: Any])?["type"] as? String, "ws")
        XCTAssertEqual((vlessWS["transport"] as? [String: Any])?["path"] as? String, "/vless")

        let vlessGRPC = try XCTUnwrap(byTag["VLESS-gRPC"])
        XCTAssertEqual((vlessGRPC["transport"] as? [String: Any])?["type"] as? String, "grpc")
        XCTAssertEqual((vlessGRPC["transport"] as? [String: Any])?["service_name"] as? String, "gun")

        let ssLegacy = try XCTUnwrap(byTag["SS-Legacy"])
        XCTAssertEqual(ssLegacy["password"] as? String, "p#w?x@y:z")

        let tuicV2 = try XCTUnwrap(byTag["TUIC-v2rayN"])
        XCTAssertEqual(tuicV2["server"] as? String, "2001:db8::1")
        XCTAssertEqual(tuicV2["password"] as? String, "test:p@ss")
        XCTAssertEqual(tuicV2["congestion_control"] as? String, "bbr")

        let tuicNeko = try XCTUnwrap(byTag["TUIC-NekoBox"])
        XCTAssertEqual(tuicNeko["udp_relay_mode"] as? String, "native")
        XCTAssertEqual((tuicNeko["tls"] as? [String: Any])?["insecure"] as? Bool, true)

        // Base64 round-trip
        let b64 = Data(list.utf8).base64EncodedString()
        let b64Snap = try ConfigurationSnapshot(name: "b64-sub", data: Data(b64.utf8))
        XCTAssertEqual(b64Snap.sourceFormat, .base64)
        XCTAssertEqual(ConfigurationInspector.inspect(snapshot: b64Snap).nodes.count, 10)
    }

    func testShareLinkDeduplicatesNamesAndRejectsInvalidWithoutLeakingSecrets() throws {
        let dup = [
            "hy2://secretA@a.example.com:443#Same",
            "hy2://secretB@b.example.com:443#Same",
            "hy2://secretC@c.example.com:443#DIRECT"
        ].joined(separator: "\n")
        let snap = try ConfigurationSnapshot(name: "dup", data: Data(dup.utf8))
        let nodes = ConfigurationInspector.inspect(snapshot: snap).nodes.map(\.id)
        XCTAssertEqual(nodes, ["Same", "Same (2)", "DIRECT (2)"])

        let badInputs = [
            "hy2://MY_SECRET_PASS@host.example.com:443?pinSHA256=deadbeef",
            "hy2://MY_SECRET_PASS@host.example.com:443?obfs=salamander",
            "hy2://MY_SECRET_PASS%GG@host.example.com:443",
            "hy2://MY_SECRET_PASS@host.example.com:443?unknownSecretParam=VALUE123",
            "vless://\(sampleUUID)@host.example.com:443?security=reality&pbk=\(samplePBK)&spx=%2F",
            "vless://\(sampleUUID)@host.example.com:443?security=none&pbk=\(samplePBK)"
        ]
        for bad in badInputs {
            XCTAssertThrowsError(try ConfigurationSnapshot(name: "bad", data: Data(bad.utf8)), bad) { error in
                let msg = error.localizedDescription
                XCTAssertFalse(msg.contains("MY_SECRET_PASS"), "Error leaked password: \(msg)")
                XCTAssertFalse(msg.contains("VALUE123"), "Error leaked query value: \(msg)")
                XCTAssertFalse(msg.contains("unknownSecretParam"), "Error leaked unknown param name: \(msg)")
                XCTAssertFalse(msg.contains("host.example.com"), "Error leaked host: \(msg)")
            }
        }
    }

    // MARK: - Clash YAML Conversion

    func testFullClashSubscriptionConvertsAndCompactsRules() throws {
        let yaml = """
        mixed-port: 7890
        mode: rule
        dns:
          enable: true
          enhanced-mode: fake-ip
          nameserver:
            - https://223.5.5.5/dns-query
            - https://1.1.1.1/dns-query
        proxies:
          - name: "🇭🇰 HK-Hy2"
            type: hysteria2
            server: hy2.example.com
            port: 443
            ports: "20000-30000"
            hop-interval: 30
            password: pw1
            up: 100 Mbps
            down: "200"
            obfs: salamander
            obfs-password: obfspw
            sni: hy2.sni.example
            alpn: [h3]
          - name: "🇯🇵 JP-VLESS"
            type: vless
            server: jp.example.com
            port: 443
            uuid: \(sampleUUID)
            tls: true
            flow: xtls-rprx-vision
            servername: reality.example.com
            client-fingerprint: chrome
            reality-opts:
              public-key: \(samplePBK)
              short-id: 01234567
          - name: "🇺🇸 US-WS"
            type: vless
            server: us.example.com
            port: 443
            uuid: \(sampleUUID)
            tls: true
            network: ws
            ws-opts:
              path: /ws
              headers:
                Host: cdn.us.example
          - name: "🇸🇬 SG-Trojan"
            type: trojan
            server: sg.example.com
            port: 443
            password: pw2
          - name: "DE-SS"
            type: ss
            server: de.example.com
            port: 8388
            cipher: aes-256-gcm
            password: pw3
          - name: "NL-VMess"
            type: vmess
            server: nl.example.com
            port: 443
            uuid: \(sampleUUID)
            alterId: 0
            cipher: auto
            tls: true
          - name: "UK-TUIC"
            type: tuic
            server: uk.example.com
            port: 8443
            uuid: \(sampleUUID)
            password: pw4
            congestion-controller: bbr
            udp-relay-mode: native
            reduce-rtt: true
            heartbeat-interval: 10000
          - name: "FR-AnyTLS"
            type: anytls
            server: fr.example.com
            port: 443
            password: pw5
            sni: fr.example.com
        proxy-groups:
          - name: 节点选择
            type: select
            proxies: [自动选择, "🇭🇰 HK-Hy2", "🇯🇵 JP-VLESS", "🇺🇸 US-WS", "🇸🇬 SG-Trojan", DE-SS, NL-VMess, UK-TUIC, FR-AnyTLS, DIRECT]
          - name: 自动选择
            type: url-test
            proxies: ["🇭🇰 HK-Hy2", "🇯🇵 JP-VLESS"]
            url: https://www.gstatic.com/generate_204
            interval: 300
        rules:
          - DOMAIN-SUFFIX,google.com,节点选择
          - DOMAIN-SUFFIX,youtube.com,节点选择
          - IP-CIDR,1.1.1.1/32,节点选择,no-resolve
          - GEOIP,LAN,DIRECT,no-resolve
          - GEOSITE,cn,DIRECT
          - GEOIP,CN,DIRECT,no-resolve
          - DST-PORT,443,节点选择
          - DST-PORT,8000-8080,节点选择
          - MATCH,节点选择
        """

        let snapshot = try ConfigurationSnapshot(name: "airport", data: Data(yaml.utf8))
        XCTAssertEqual(snapshot.sourceFormat, .clashYAML)
        XCTAssertTrue(snapshot.compatWarnings.contains { $0.contains("dns") })
        XCTAssertTrue(snapshot.compatWarnings.contains { $0.contains("50ms") })
        XCTAssertTrue(snapshot.compatWarnings.contains { $0.contains("端口") })

        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
        let outbounds = try XCTUnwrap(obj["outbounds"] as? [[String: Any]])
        XCTAssertEqual(outbounds.count, 11) // 8 proxies + 2 groups + DIRECT

        let route = try XCTUnwrap(obj["route"] as? [String: Any])
        let rules = try XCTUnwrap(route["rules"] as? [[String: Any]])
        let mergedSuffix = try XCTUnwrap(rules.first { $0["domain_suffix"] != nil })
        XCTAssertEqual(mergedSuffix["domain_suffix"] as? [String], ["google.com", "youtube.com"])
        XCTAssertTrue(rules.contains { ($0["ip_is_private"] as? Bool) == true && ($0["outbound"] as? String) == "DIRECT" })
        XCTAssertTrue(rules.contains { ($0["port_range"] as? [String]) == ["8000:8080"] })
        XCTAssertEqual(route["final"] as? String, "节点选择")

        let dns = try XCTUnwrap(obj["dns"] as? [String: Any])
        let dnsRules = try XCTUnwrap(dns["rules"] as? [[String: Any]])
        XCTAssertTrue(dnsRules.contains { ($0["rule_set"] as? [String]) == ["geosite-cn"] && ($0["server"] as? String) == "local-dns" })

        let ruleSets = try XCTUnwrap(route["rule_set"] as? [[String: Any]])
        XCTAssertEqual(Set(ruleSets.compactMap { $0["tag"] as? String }), ["geoip-cn", "geosite-cn"])

        // Ensure rewriteRoute preserves sourceFormat and compatWarnings.
        let rewritten = try ConfigurationInspector.rewriteRoute(
            from: snapshot,
            mode: .global,
            groupSelections: ["节点选择": "🇯🇵 JP-VLESS"],
            primaryGroupID: "节点选择"
        )
        XCTAssertEqual(rewritten.sourceFormat, .clashYAML)
        XCTAssertEqual(rewritten.compatWarnings, snapshot.compatWarnings)
    }

    func testSingleNodeIsolationAndRollbackOnFailure() throws {
        let partialYAML = """
        proxies:
          - name: Good-Node
            type: ss
            server: good.example.com
            port: 8388
            cipher: aes-128-gcm
            password: pw1
          - name: Bad-Plugin
            type: ss
            server: bad.example.com
            port: 8388
            cipher: aes-128-gcm
            password: pw2
            plugin: obfs
        proxy-groups:
          - name: 节点选择
            type: select
            proxies: [Good-Node, Bad-Plugin]
          - name: 仅坏节点
            type: select
            proxies: [Bad-Plugin]
        rules:
          - MATCH,节点选择
        """
        let snap = try ConfigurationSnapshot(name: "partial", data: Data(partialYAML.utf8))
        XCTAssertEqual(ConfigurationInspector.inspect(snapshot: snap).nodes.map(\.id), ["Good-Node"])
        XCTAssertTrue(snap.compatWarnings.contains { $0.contains("Bad-Plugin") })
        XCTAssertTrue(snap.compatWarnings.contains { $0.contains("仅坏节点") })

        // Rule targeting skipped node must hard-fail and keep previous snapshot intact.
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let files = try SharedFiles(root: root)
        _ = try files.saveProfileSnapshot(snap, source: .local, compatWarnings: snap.compatWarnings)

        let badTargetYAML = """
        proxies:
          - name: Good-Node
            type: ss
            server: good.example.com
            port: 8388
            cipher: aes-128-gcm
            password: pw1
          - name: Bad-Plugin
            type: ss
            server: bad.example.com
            port: 8388
            cipher: aes-128-gcm
            password: pw2
            plugin: obfs
        rules:
          - DOMAIN-SUFFIX,example.com,Bad-Plugin
          - MATCH,Good-Node
        """
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "bad-target", data: Data(badTargetYAML.utf8)))
        XCTAssertEqual(try files.load().revision, snap.revision)
    }

    func testRejectsProcessRulesAndUnsupportedTopLevelOrGroups() {
        let baseProxies = """
        proxies:
          - name: N1
            type: ss
            server: a.example.com
            port: 8388
            cipher: aes-128-gcm
            password: pw
        """

        let cases: [(String, String)] = [
            ("\(baseProxies)\nrules:\n  - PROCESS-NAME,curl,N1\n  - MATCH,N1\n", "进程"),
            ("\(baseProxies)\nhosts:\n  internal.example: 10.1.2.3\n", "hosts"),
            ("\(baseProxies)\ndns:\n  nameserver-policy:\n    '+.corp.example': 10.0.0.53\n", "nameserver-policy"),
            ("\(baseProxies)\ndns:\n  nameserver:\n    - 192.168.1.1\n", "内网"),
            ("\(baseProxies)\nsniffer:\n  enable: true\n", "sniffer"),
            ("\(baseProxies)\ntun:\n  enable: true\n", "tun"),
            ("\(baseProxies)\nproxy-providers:\n  p1:\n    type: http\n", "proxy-providers"),
            ("\(baseProxies)\nrule-providers:\n  r1:\n    type: http\n", "rule-providers"),
            ("\(baseProxies)\nproxy-groups:\n  - name: FB\n    type: fallback\n    proxies: [N1]\n", "fallback"),
            ("\(baseProxies)\nproxy-groups:\n  - name: LB\n    type: load-balance\n    proxies: [N1]\n", "load-balance"),
            ("\(baseProxies)\nproxy-groups:\n  - name: U\n    type: select\n    use: [p1]\n", "use")
        ]

        for (yaml, keyword) in cases {
            XCTAssertThrowsError(try ConfigurationSnapshot(name: "reject", data: Data(yaml.utf8)), "Expected reject for \(keyword)") { err in
                XCTAssertTrue(err.localizedDescription.contains(keyword), "Expected '\(keyword)' in '\(err.localizedDescription)'")
                XCTAssertFalse(err.localizedDescription.contains("10.1.2.3"))
                XCTAssertFalse(err.localizedDescription.contains("192.168.1.1"))
            }
        }
    }

    func testQuotedBooleansAndScalarHy2PortsArePreserved() throws {
        let yaml = """
        proxies:
          - name: VLESS-Quoted
            type: vless
            server: vless.example.com
            port: 443
            uuid: \(sampleUUID)
            tls: "true"
            skip-cert-verify: "true"
            udp: "false"
            alpn: h3
          - name: Hy2-Int-Ports
            type: hysteria2
            server: hy2.example.com
            port: 443
            ports: 8443
            password: pw
            alpn: h3
        """
        let snapshot = try ConfigurationSnapshot(name: "quoted-bools", data: Data(yaml.utf8))
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
        let outbounds = try XCTUnwrap(obj["outbounds"] as? [[String: Any]])
        let vless = try XCTUnwrap(outbounds.first { ($0["tag"] as? String) == "VLESS-Quoted" })
        let vlessTLS = try XCTUnwrap(vless["tls"] as? [String: Any])
        XCTAssertEqual(vlessTLS["enabled"] as? Bool, true)
        XCTAssertEqual(vlessTLS["insecure"] as? Bool, true)
        XCTAssertEqual(vlessTLS["alpn"] as? [String], ["h3"])
        XCTAssertEqual(vless["network"] as? String, "tcp")

        let hy2 = try XCTUnwrap(outbounds.first { ($0["tag"] as? String) == "Hy2-Int-Ports" })
        XCTAssertEqual(hy2["server_ports"] as? [String], ["8443:8443"])
        XCTAssertNil(hy2["server_port"])
        XCTAssertEqual((hy2["tls"] as? [String: Any])?["alpn"] as? [String], ["h3"])
    }

    func testInvalidQuotedTLSIsRejectedInsteadOfDisablingTLS() {
        let yaml = """
        proxies:
          - name: VLESS-Bad-TLS
            type: vless
            server: vless.example.com
            port: 443
            uuid: \(sampleUUID)
            tls: "yes"
        """
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "bad-tls", data: Data(yaml.utf8))) { error in
            XCTAssertTrue(error.localizedDescription.contains("tls"), error.localizedDescription)
        }
    }
}
