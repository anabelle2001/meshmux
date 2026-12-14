package memtun

import (
	"os"

	"github.com/netbirdio/wireguard-go/tun"
)

// NetBirdTUN is a device for github.com/netbirdio/wireguard-go/tun.
type NetBirdTUN struct {
	d      *device
	events chan tun.Event
}

var _ tun.Device = (*NetBirdTUN)(nil)

// OpenNetBird opens a new device on p.
func (p *Pipe) OpenNetBird(name string) *NetBirdTUN {
	t := &NetBirdTUN{events: make(chan tun.Event, 1)}
	t.events <- tun.EventUp
	t.d = p.open(name, func() { close(t.events) })
	return t
}

func (t *NetBirdTUN) File() *os.File { return nil }

// Read copies packets to bufs[i][offset:] and their lengths to sizes[i].
func (t *NetBirdTUN) Read(bufs [][]byte, sizes []int, offset int) (int, error) {
	return t.d.read(func(i int, pkt []byte) bool {
		if offset+len(pkt) > len(bufs[i]) {
			return false
		}
		sizes[i] = copy(bufs[i][offset:], pkt)
		return true
	}, min(len(bufs), len(sizes), BatchSize))
}

func (t *NetBirdTUN) Write(bufs [][]byte, offset int) (int, error) {
	return t.d.write(bufs, offset)
}

func (t *NetBirdTUN) MTU() (int, error)        { return t.d.pipe.mtu, nil }
func (t *NetBirdTUN) Name() (string, error)    { return t.d.name, nil }
func (t *NetBirdTUN) Events() <-chan tun.Event { return t.events }
func (t *NetBirdTUN) Close() error             { return t.d.close() }
func (t *NetBirdTUN) BatchSize() int           { return BatchSize }
