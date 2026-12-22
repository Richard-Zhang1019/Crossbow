package tunnelcore

import (
	"sync"
	"sync/atomic"
	"testing"
)

type testPlatform struct{}

func (testPlatform) ApplyNetworkSettings(string) error    { return nil }
func (testPlatform) StartMonitor(InterfaceListener) error { return nil }
func (testPlatform) StopMonitor() error                   { return nil }
func (testPlatform) Interfaces() (string, error) {
	return `[{"name":"en0","index":5,"mtu":1500,"flags":65,"type":0,"addresses":["192.0.2.2/24"]}]`, nil
}
func TestInterfacesPreserveAddressAndFlags(t *testing.T) {
	a := &adapter{native: testPlatform{}}
	it, err := a.GetInterfaces()
	if err != nil {
		t.Fatal(err)
	}
	if !it.HasNext() {
		t.Fatal("missing interface")
	}
	v := it.Next()
	if v.Name != "en0" || v.Index != 5 || v.Flags != 65 || v.Addresses.Len() != 1 || v.Addresses.Next() != "192.0.2.2/24" || it.HasNext() {
		t.Fatal("interface mapping lost data")
	}
}
type recordingPlatform struct {
	mu          sync.Mutex
	listener    InterfaceListener
	startCalled atomic.Int32
	stopCalled  atomic.Int32
	onStart     func()
}

func (p *recordingPlatform) ApplyNetworkSettings(string) error { return nil }
func (p *recordingPlatform) StartMonitor(l InterfaceListener) error {
	p.startCalled.Add(1)
	p.mu.Lock()
	p.listener = l
	onStart := p.onStart
	p.mu.Unlock()
	if onStart != nil {
		onStart()
	}
	return nil
}
func (p *recordingPlatform) StopMonitor() error {
	p.stopCalled.Add(1)
	return nil
}
func (p *recordingPlatform) Interfaces() (string, error) { return "[]", nil }

type countingUpdateListener struct {
	calls atomic.Int32
}

func (c *countingUpdateListener) UpdateDefaultInterface(string, int32, bool, bool) {
	c.calls.Add(1)
}
func (*countingUpdateListener) UpdateNetworkPath(string) {}

func TestStopMonitorClosesListenerAndBlocksSubsequentUpdates(t *testing.T) {
	p := &recordingPlatform{}
	a := &adapter{native: p}
	target := &countingUpdateListener{}
	if err := a.StartDefaultInterfaceMonitor(target); err != nil {
		t.Fatal(err)
	}
	p.mu.Lock()
	l := p.listener
	p.mu.Unlock()
	if l == nil {
		t.Fatal("missing wrapped listener")
	}
	l.Update("en0", 1, false, false)
	if got := target.calls.Load(); got != 1 {
		t.Fatalf("expected 1 update before stop, got %d", got)
	}
	if err := a.stopMonitor(); err != nil {
		t.Fatal(err)
	}
	if p.stopCalled.Load() != 1 {
		t.Fatal("expected native StopMonitor to be called")
	}
	l.Update("en0", 1, false, false)
	if got := target.calls.Load(); got != 1 {
		t.Fatalf("expected no updates after stop, got %d", got)
	}
}

func TestConcurrentMonitorUpdateAndStop(t *testing.T) {
	p := &recordingPlatform{}
	a := &adapter{native: p}
	target := &countingUpdateListener{}
	if err := a.StartDefaultInterfaceMonitor(target); err != nil {
		t.Fatal(err)
	}
	p.mu.Lock()
	l := p.listener
	p.mu.Unlock()

	var wg sync.WaitGroup
	for i := 0; i < 8; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for j := 0; j < 200; j++ {
				l.Update("en0", 1, false, false)
			}
		}()
	}
	wg.Add(1)
	go func() {
		defer wg.Done()
		_ = a.stopMonitor()
	}()
	wg.Wait()
}

func TestStartMonitorDuringCloseRejectsAndCleansUp(t *testing.T) {
	p1 := &recordingPlatform{}
	a1 := &adapter{native: p1}
	a1.closing.Store(true)
	target := &countingUpdateListener{}
	if err := a1.StartDefaultInterfaceMonitor(target); err == nil {
		t.Fatal("expected error when starting monitor on closing adapter")
	}
	if p1.startCalled.Load() != 0 {
		t.Fatal("native StartMonitor must not be called after close")
	}

	p2 := &recordingPlatform{}
	a2 := &adapter{native: p2}
	p2.onStart = func() {
		a2.closing.Store(true)
	}
	if err := a2.StartDefaultInterfaceMonitor(target); err == nil {
		t.Fatal("expected error when adapter closes during StartMonitor")
	}
	if p2.stopCalled.Load() != 1 {
		t.Fatalf("expected StopMonitor cleanup once, got %d", p2.stopCalled.Load())
	}
	p2.mu.Lock()
	l := p2.listener
	p2.mu.Unlock()
	if l == nil {
		t.Fatal("expected wrapped listener to be recorded")
	}
	l.Update("en0", 1, false, false)
	if got := target.calls.Load(); got != 0 {
		t.Fatalf("expected listener to be closed after cleanup, got %d calls", got)
	}
}
func TestPinnedConfigValidation(t *testing.T) {
	good := `{"dns":{"servers":[{"type":"udp","tag":"local","server":"223.5.5.5"}],"final":"local"},"inbounds":[{"type":"tun","tag":"crossbow-tun","address":["172.19.0.1/30","fdfe:dcba:9876::1/126"],"auto_route":true,"strict_route":true,"mtu":1500,"stack":"gvisor"}],"outbounds":[{"type":"direct","tag":"direct"}],"route":{"auto_detect_interface":true,"rules":[{"protocol":"dns","action":"hijack-dns"}],"final":"direct"}}`
	if err := Check(good); err != nil {
		t.Fatal(err)
	}
	ipv4OnlyExclude := `{"dns":{"servers":[{"type":"udp","tag":"local","server":"223.5.5.5"}],"final":"local"},"inbounds":[{"type":"tun","tag":"crossbow-tun","address":["172.19.0.1/30"],"route_exclude_address":["10.0.0.0/8","100.64.0.0/10","127.0.0.0/8","169.254.0.0/16","172.16.0.0/12","192.168.0.0/16"],"auto_route":true,"strict_route":true,"mtu":1500,"stack":"gvisor"}],"outbounds":[{"type":"direct","tag":"direct"}],"route":{"auto_detect_interface":true,"rules":[{"protocol":"dns","action":"hijack-dns"}],"final":"direct"}}`
	if err := Check(ipv4OnlyExclude); err != nil {
		t.Fatalf("IPv4-only route_exclude_address rejected: %v", err)
	}
	dualStackExclude := `{"dns":{"servers":[{"type":"udp","tag":"local","server":"223.5.5.5"}],"final":"local"},"inbounds":[{"type":"tun","tag":"crossbow-tun","address":["172.19.0.1/30","fdfe:dcba:9876::1/126"],"route_exclude_address":["10.0.0.0/8","100.64.0.0/10","127.0.0.0/8","169.254.0.0/16","172.16.0.0/12","192.168.0.0/16","fc00::/7","fe80::/10"],"auto_route":true,"strict_route":true,"mtu":1500,"stack":"gvisor"}],"outbounds":[{"type":"direct","tag":"direct"}],"route":{"auto_detect_interface":true,"rules":[{"protocol":"dns","action":"hijack-dns"}],"final":"direct"}}`
	if err := Check(dualStackExclude); err != nil {
		t.Fatalf("dual-stack route_exclude_address rejected: %v", err)
	}
	if err := Check(`{"outbounds":[{"type":"not-a-protocol"}]}`); err == nil {
		t.Fatal("unknown protocol accepted")
	}
}

func TestMigratedSubscriptionPassesSingBox114Check(t *testing.T) {
	migrated := `{
		"dns": {
			"rules": [
				{"clash_mode": "global", "server": "remote"},
				{"clash_mode": "direct", "server": "local"},
				{"rule_set": ["geosite-cn"], "server": "local"},
				{"action": "predefined", "domain": ["ads.example.com"], "rcode": "NOERROR"}
			],
			"servers": [
				{"detour": "节点选择", "path": "/dns-query", "server": "1.1.1.1", "tag": "remote", "type": "https"},
				{"path": "/dns-query", "server": "223.5.5.5", "tag": "local", "type": "https"}
			],
			"strategy": "prefer_ipv4"
		},
		"experimental": {
			"cache_file": {"cache_id": "cache_db", "enabled": true, "path": "cache.db", "store_fakeip": true}
		},
		"inbounds": [
			{"address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"], "auto_route": true, "mtu": 1500, "stack": "gvisor", "strict_route": true, "tag": "crossbow-tun", "type": "tun"}
		],
		"log": {"level": "info", "timestamp": true},
		"outbounds": [
			{"default": "自动选择", "outbounds": ["自动选择", "node-vless", "node-anytls", "node-hy2", "node-ss"], "tag": "节点选择", "type": "selector"},
			{"default": "block", "outbounds": ["block", "direct"], "tag": "广告拦截", "type": "selector"},
			{"outbounds": ["node-vless", "node-anytls", "node-hy2", "node-ss"], "tag": "自动选择", "type": "urltest"},
			{"server": "example.com", "server_port": 443, "tag": "node-vless", "tls": {"enabled": true, "server_name": "example.com"}, "type": "vless", "uuid": "00000000-0000-0000-0000-000000000000"},
			{"password": "test-password", "server": "example.com", "server_port": 443, "tag": "node-anytls", "tls": {"enabled": true, "server_name": "example.com"}, "type": "anytls"},
			{"password": "test-password", "server": "example.com", "server_port": 443, "tag": "node-hy2", "tls": {"enabled": true, "server_name": "example.com"}, "type": "hysteria2"},
			{"method": "aes-256-gcm", "password": "test-password", "server": "example.com", "server_port": 8388, "tag": "node-ss", "type": "shadowsocks"},
			{"tag": "block", "type": "block"},
			{"tag": "direct", "type": "direct"}
		],
		"route": {
			"auto_detect_interface": true,
			"default_domain_resolver": "local",
			"rule_set": [
				{"download_detour": "自动选择", "format": "binary", "tag": "geosite-cn", "type": "remote", "url": "https://example.com/geosite-cn.srs"},
				{"download_detour": "自动选择", "format": "binary", "tag": "geoip-cn", "type": "remote", "url": "https://example.com/geoip-cn.srs"}
			],
			"rules": [
				{"action": "hijack-dns", "protocol": "dns"},
				{"clash_mode": "direct", "outbound": "direct"},
				{"clash_mode": "global", "outbound": "节点选择"},
				{"ip_is_private": true, "outbound": "direct"},
				{"outbound": "direct", "rule_set": ["geosite-cn", "geoip-cn"]}
			]
		}
	}`
	if err := Check(migrated); err != nil {
		t.Fatalf("migrated subscription rejected by sing-box 1.14.9: %v", err)
	}
}
