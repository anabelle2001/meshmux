package memtun

import (
	"bytes"
	"errors"
	"os"
	"sync"
	"testing"
	"time"

	nbtun "github.com/netbirdio/wireguard-go/tun"
	tstun "github.com/tailscale/wireguard-go/tun"
)

type sink struct {
	mu   sync.Mutex
	pkts [][]byte
}

func (s *sink) deliver(b []byte) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.pkts = append(s.pkts, bytes.Clone(b))
}

func pkt(n int, fill byte) []byte { return bytes.Repeat([]byte{fill}, n) }

func TestNetBirdReadWrite(t *testing.T) {
	var s sink
	p := NewPipe(1280, 8, s.deliver)
	dev := p.OpenNetBird("mm1")
	if ev := <-dev.Events(); ev != nbtun.EventUp {
		t.Fatalf("first event = %v, want EventUp", ev)
	}

	for i := range 3 {
		if !p.Send(pkt(100+i, byte(i))) {
			t.Fatalf("send %d dropped", i)
		}
	}
	const off = 16
	bufs := make([][]byte, 4)
	for i := range bufs {
		bufs[i] = make([]byte, off+1500)
	}
	sizes := make([]int, 4)
	n, err := dev.Read(bufs, sizes, off)
	if err != nil || n != 3 {
		t.Fatalf("Read = %d, %v; want 3, nil", n, err)
	}
	for i := range n {
		if sizes[i] != 100+i || bufs[i][off] != byte(i) {
			t.Errorf("packet %d: size %d first byte %d", i, sizes[i], bufs[i][off])
		}
	}

	w := [][]byte{append(make([]byte, off), pkt(60, 7)...), append(make([]byte, off), pkt(40, 8)...)}
	if n, err := dev.Write(w, off); n != 2 || err != nil {
		t.Fatalf("Write = %d, %v", n, err)
	}
	if len(s.pkts) != 2 || len(s.pkts[0]) != 60 || s.pkts[1][0] != 8 {
		t.Fatalf("delivered %v", s.pkts)
	}
}

func TestTailscaleSlabLayout(t *testing.T) {
	p := NewPipe(1280, 8, func([]byte) {})
	dev := p.OpenTailscale("mm2")
	p.Send(pkt(100, 1))
	p.Send(pkt(200, 2))
	p.Send(pkt(300, 3))

	// Room for the first two packets only.
	slab := make([]byte, 3*tstun.ReadPacketSpacing+100+200+50)
	packets := make([]tstun.ReadPacket, BatchSize)
	n, err := dev.Read(slab, packets)
	if err != nil || n != 2 {
		t.Fatalf("Read = %d, %v; want 2", n, err)
	}
	if packets[0].Offset != tstun.ReadPacketSpacing || packets[0].Size != 100 {
		t.Errorf("packet 0 = %+v", packets[0])
	}
	if packets[1].Offset != 2*tstun.ReadPacketSpacing+100 || packets[1].Size != 200 {
		t.Errorf("packet 1 = %+v", packets[1])
	}
	if slab[packets[1].Offset] != 2 {
		t.Errorf("packet 1 content wrong")
	}

	// The packet that did not fit comes first in the next read.
	n, err = dev.Read(slab, packets)
	if err != nil || n != 1 || packets[0].Size != 300 {
		t.Fatalf("second Read = %d, %v, %+v", n, err, packets[0])
	}
}

func TestCloseUnblocksReadAndReopen(t *testing.T) {
	p := NewPipe(1280, 8, func([]byte) {})
	dev := p.OpenNetBird("mm3")
	done := make(chan error, 1)
	go func() {
		bufs := [][]byte{make([]byte, 1500)}
		_, err := dev.Read(bufs, make([]int, 1), 0)
		done <- err
	}()
	time.Sleep(20 * time.Millisecond)
	dev.Close()
	dev.Close() // twice is fine
	select {
	case err := <-done:
		if !errors.Is(err, os.ErrClosed) {
			t.Fatalf("Read after Close: %v", err)
		}
	case <-time.After(time.Second):
		t.Fatal("Read not unblocked by Close")
	}
	if _, err := dev.Write([][]byte{{1}}, 0); !errors.Is(err, os.ErrClosed) {
		t.Fatalf("Write after Close: %v", err)
	}
	for range dev.Events() {
	} // closed channel ends the loop

	// Packets queued while no device is open reach the next one.
	p.Send(pkt(10, 9))
	dev2 := p.OpenNetBird("mm3")
	bufs := [][]byte{make([]byte, 1500)}
	sizes := []int{0}
	if n, err := dev2.Read(bufs, sizes, 0); n != 1 || err != nil || sizes[0] != 10 {
		t.Fatalf("reopened Read = %d, %v, %d", n, err, sizes[0])
	}
}

func TestSendDropsWhenFull(t *testing.T) {
	p := NewPipe(1280, 2, func([]byte) {})
	if !p.Send([]byte{1}) || !p.Send([]byte{2}) {
		t.Fatal("first sends dropped")
	}
	if p.Send([]byte{3}) {
		t.Fatal("send into full queue succeeded")
	}
	if p.Dropped() != 1 {
		t.Fatalf("Dropped = %d", p.Dropped())
	}
	p.Drain()
	if !p.Send([]byte{4}) {
		t.Fatal("send after drain dropped")
	}
}

func TestOversizePacketDropped(t *testing.T) {
	p := NewPipe(1280, 4, func([]byte) {})
	dev := p.OpenNetBird("mm4")
	p.Send(pkt(2000, 1))
	p.Send(pkt(10, 2))
	bufs := [][]byte{make([]byte, 1500)}
	sizes := []int{0}
	n, err := dev.Read(bufs, sizes, 0)
	if n != 1 || err != nil || sizes[0] != 10 {
		t.Fatalf("Read = %d, %v, size %d; want the 10-byte packet", n, err, sizes[0])
	}
	if p.Dropped() != 1 {
		t.Fatalf("Dropped = %d", p.Dropped())
	}
}
