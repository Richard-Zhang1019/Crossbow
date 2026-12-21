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
	stopCalled  atomic.Int32
}

func (p *recordingPlatform) ApplyNetworkSettings(string) error { return nil }
func (p *recordingPlatform) StartMonitor(l InterfaceListener) error {
	p.mu.Lock()
	p.listener = l
	p.mu.Unlock()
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
func TestPinnedConfigValidation(t *testing.T) {
	good := `{"dns":{"servers":[{"type":"udp","tag":"local","server":"223.5.5.5"}],"final":"local"},"inbounds":[{"type":"tun","tag":"crossbow-tun","address":["172.19.0.1/30","fdfe:dcba:9876::1/126"],"auto_route":true,"strict_route":true,"mtu":1500,"stack":"gvisor"}],"outbounds":[{"type":"direct","tag":"direct"}],"route":{"auto_detect_interface":true,"rules":[{"protocol":"dns","action":"hijack-dns"}],"final":"direct"}}`
	if err := Check(good); err != nil {
		t.Fatal(err)
	}
	if err := Check(`{"outbounds":[{"type":"not-a-protocol"}]}`); err == nil {
		t.Fatal("unknown protocol accepted")
	}
}
