package memtun

import (
	"os"

	"github.com/tailscale/wireguard-go/tun"
)

// TailscaleTUN is a device for github.com/tailscale/wireguard-go/tun.
type TailscaleTUN struct {
	d      *device
	events chan tun.Event
}

var _ tun.Device = (*TailscaleTUN)(nil)

// OpenTailscale opens a new device on p.
func (p *Pipe) OpenTailscale(name string) *TailscaleTUN {
	t := &TailscaleTUN{events: make(chan tun.Event, 1)}
	t.events <- tun.EventUp
	t.d = p.open(name, func() { close(t.events) })
	return t
}

func (t *TailscaleTUN) File() *os.File { return nil }

// Read implements the fork's slab interface: packets are laid out in slab
// with tun.ReadPacketSpacing bytes before, between and after them.
func (t *TailscaleTUN) Read(slab []byte, packets []tun.ReadPacket) (int, error) {
	pos := tun.ReadPacketSpacing
	return t.d.read(func(i int, pkt []byte) bool {
		end := pos + len(pkt)
		if end+tun.ReadPacketSpacing > len(slab) {
			return false
		}
		copy(slab[pos:end], pkt)
		packets[i] = tun.ReadPacket{Offset: pos, Size: len(pkt)}
		pos = end + tun.ReadPacketSpacing
		return true
	}, min(len(packets), BatchSize))
}

func (t *TailscaleTUN) Write(bufs [][]byte, offset int) (int, error) {
	return t.d.write(bufs, offset)
}

func (t *TailscaleTUN) MTU() (int, error)        { return t.d.pipe.mtu, nil }
func (t *TailscaleTUN) Name() (string, error)    { return t.d.name, nil }
func (t *TailscaleTUN) Events() <-chan tun.Event { return t.events }
func (t *TailscaleTUN) Close() error             { return t.d.close() }
func (t *TailscaleTUN) BatchSize() int           { return BatchSize }
