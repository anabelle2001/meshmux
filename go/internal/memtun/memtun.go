// Package memtun is an in-memory TUN device: packets the overlay client
// writes go to a callback, and packets given to Send come out of Read.
//
// One Pipe belongs to one client instance and outlives the TUN devices opened
// on it. A client may open a new device whenever it rebuilds its interface
// (closing a WireGuard device also closes its TUN), so each Open returns a
// fresh device whose Close unblocks only its own Reads. Packets queued with
// Send survive a reopen.
//
// Adapters for the two wireguard-go forks live in tailscale.go and netbird.go.
package memtun

import (
	"errors"
	"os"
	"sync"
	"sync/atomic"
)

// BatchSize is how many packets a device hands over per Read or Write call.
const BatchSize = 32

// DefaultQueueLen is the number of packets Send buffers before dropping.
const DefaultQueueLen = 1024

// Pipe connects the host to the devices a client opens.
type Pipe struct {
	mtu     int
	deliver func([]byte)
	out     chan []byte // host -> client (Read)

	dropped atomic.Uint64
}

// NewPipe returns a pipe whose devices report mtu and pass every packet the
// client writes to deliver. deliver must not keep the slice after returning
// and must not block for long. queueLen bounds the packets Send buffers.
func NewPipe(mtu int, queueLen int, deliver func([]byte)) *Pipe {
	if queueLen <= 0 {
		queueLen = DefaultQueueLen
	}
	return &Pipe{mtu: mtu, deliver: deliver, out: make(chan []byte, queueLen)}
}

// Send queues a copy of pkt for the client to Read. It never blocks: it
// returns false and drops the packet when the queue is full.
func (p *Pipe) Send(pkt []byte) bool {
	if len(pkt) == 0 {
		return false
	}
	b := make([]byte, len(pkt))
	copy(b, pkt)
	select {
	case p.out <- b:
		return true
	default:
		p.dropped.Add(1)
		return false
	}
}

// Dropped is the number of packets Send has dropped so far.
func (p *Pipe) Dropped() uint64 { return p.dropped.Load() }

// Drain discards everything queued by Send.
func (p *Pipe) Drain() {
	for {
		select {
		case <-p.out:
		default:
			return
		}
	}
}

// device is the fork-independent part of one opened TUN.
type device struct {
	pipe    *Pipe
	name    string
	closed  chan struct{}
	once    sync.Once
	onClose func() // closes the adapter's event channel

	readMu  sync.Mutex
	pending []byte // packet that did not fit into the previous Read
}

func (p *Pipe) open(name string, onClose func()) *device {
	return &device{
		pipe:    p,
		name:    name,
		closed:  make(chan struct{}),
		onClose: onClose,
	}
}

// read blocks for the first packet, then takes up to max-1 more that are
// already queued, without blocking. fill is called once per packet and
// returns false when it has no room for it; that packet is then kept as the
// first of the next call.
func (d *device) read(fill func(i int, pkt []byte) bool, max int) (int, error) {
	d.readMu.Lock()
	defer d.readMu.Unlock()
	for {
		var first []byte
		if d.pending != nil {
			first, d.pending = d.pending, nil
		} else {
			select {
			case <-d.closed:
				return 0, os.ErrClosed
			case first = <-d.pipe.out:
			}
		}
		if fill(0, first) {
			break
		}
		// Larger than the caller's buffer (beyond the MTU): drop it, as a
		// real TUN would not deliver it either, and wait for the next one.
		d.pipe.dropped.Add(1)
	}
	n := 1
	for n < max {
		select {
		case pkt := <-d.pipe.out:
			if !fill(n, pkt) {
				d.pending = pkt
				return n, nil
			}
			n++
		default:
			return n, nil
		}
	}
	return n, nil
}

func (d *device) write(bufs [][]byte, offset int) (int, error) {
	select {
	case <-d.closed:
		return 0, os.ErrClosed
	default:
	}
	for _, b := range bufs {
		if offset > len(b) {
			return 0, errors.New("memtun: offset beyond buffer")
		}
		if pkt := b[offset:]; len(pkt) > 0 {
			d.pipe.deliver(pkt)
		}
	}
	return len(bufs), nil
}

func (d *device) close() error {
	d.once.Do(func() {
		close(d.closed)
		d.onClose()
	})
	return nil
}
