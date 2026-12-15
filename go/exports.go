package main

// The C ABI described in meshmux_go.h. That header is the contract; it is not
// included here because cgo's generated declarations drop `const` and would
// conflict with it. The types below are ABI-identical to the header's.

/*
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

typedef void (*mmgo_packet_fn)(uint64_t handle, const uint8_t *packet, size_t len);
typedef void (*mmgo_event_fn)(uint64_t handle, const char *json);

static inline void mmgo_call_packet(mmgo_packet_fn f, uint64_t h, const uint8_t *p, size_t n) {
	if (f) f(h, p, n);
}
static inline void mmgo_call_event(mmgo_event_fn f, uint64_t h, const char *j) {
	if (f) f(h, j);
}
*/
import "C"

import (
	"sync"
	"sync/atomic"
	"unsafe"
)

var (
	callbacksMu sync.RWMutex
	onPacketFn  C.mmgo_packet_fn
	onEventFn   C.mmgo_event_fn
	initialized atomic.Bool
)

// Test hooks that replace the C callbacks; nil outside tests.
var (
	packetHook func(h uint64, pkt []byte)
	eventHook  func(h uint64, json []byte)
)

func deliverPacket(h uint64, pkt []byte) {
	if len(pkt) == 0 {
		return
	}
	if packetHook != nil {
		packetHook(h, pkt)
		return
	}
	callbacksMu.RLock()
	f := onPacketFn
	callbacksMu.RUnlock()
	// pkt is Go memory without Go pointers inside, which cgo allows passing
	// for the duration of the call.
	C.mmgo_call_packet(f, C.uint64_t(h), (*C.uint8_t)(unsafe.Pointer(&pkt[0])), C.size_t(len(pkt)))
}

func deliverEvent(h uint64, json []byte) {
	if eventHook != nil {
		eventHook(h, json)
		return
	}
	callbacksMu.RLock()
	f := onEventFn
	callbacksMu.RUnlock()
	cs := C.CString(string(json))
	defer C.free(unsafe.Pointer(cs))
	C.mmgo_call_event(f, C.uint64_t(h), cs)
}

//export mmgo_init
func mmgo_init(onPacket C.mmgo_packet_fn, onEvent C.mmgo_event_fn) {
	callbacksMu.Lock()
	onPacketFn = onPacket
	onEventFn = onEvent
	callbacksMu.Unlock()
	if initialized.CompareAndSwap(false, true) {
		initProcess()
	}
}

//export mmgo_new
func mmgo_new(configJSON *C.char) C.uint64_t {
	if configJSON == nil {
		setLastError("config_json is NULL")
		return 0
	}
	h, err := newInstance(C.GoString(configJSON))
	if err != nil {
		setLastError(err.Error())
		return 0
	}
	return C.uint64_t(h)
}

//export mmgo_start
func mmgo_start(handle C.uint64_t) C.int {
	return result(withInstance(uint64(handle), (*instance).start))
}

//export mmgo_stop
func mmgo_stop(handle C.uint64_t) C.int {
	return result(withInstance(uint64(handle), (*instance).stop))
}

//export mmgo_free
func mmgo_free(handle C.uint64_t) {
	freeInstance(uint64(handle))
}

//export mmgo_send
func mmgo_send(handle C.uint64_t, packet *C.uint8_t, n C.size_t) {
	if packet == nil || n == 0 {
		return
	}
	inst := lookup(uint64(handle))
	if inst == nil {
		return
	}
	// Pipe.Send copies, so the caller's buffer is not kept.
	inst.pipe.Send(unsafe.Slice((*byte)(unsafe.Pointer(packet)), int(n)))
}

//export mmgo_logout
func mmgo_logout(handle C.uint64_t) C.int {
	return result(withInstance(uint64(handle), (*instance).logout))
}

//export mmgo_login
func mmgo_login(handle C.uint64_t) C.int {
	return result(withInstance(uint64(handle), (*instance).login))
}

//export mmgo_set_exit_node
func mmgo_set_exit_node(handle C.uint64_t, id *C.char) C.int {
	want := ""
	if id != nil {
		want = C.GoString(id)
	}
	return result(withInstance(uint64(handle), func(i *instance) error { return i.setExitNode(want) }))
}

//export mmgo_last_error
func mmgo_last_error() *C.char {
	msg, ok := lastError()
	if !ok {
		return nil
	}
	return C.CString(msg)
}

//export mmgo_free_string
func mmgo_free_string(s *C.char) {
	if s != nil {
		C.free(unsafe.Pointer(s))
	}
}

func result(err error) C.int {
	if err != nil {
		setLastError(err.Error())
		return -1
	}
	return 0
}

func main() {}
