//go:build android

package main

import (
	"net"

	"github.com/wlynxg/anet"
	"tailscale.com/net/netmon"
)

// Android 11+ denies apps the netlink bind that Go's net.Interfaces uses, so
// tsnet fails at start with "route ip+net: netlinkrib: permission denied".
// The official Tailscale app passes the interface list over JNI instead.
// anet (already in the build via NetBird) reads the same information with
// netlink calls Android still allows.
func init() {
	netmon.RegisterInterfaceGetter(func() ([]netmon.Interface, error) {
		ifs, err := anet.Interfaces()
		if err != nil {
			return nil, err
		}
		out := make([]netmon.Interface, 0, len(ifs))
		for i := range ifs {
			ifi := &ifs[i]
			addrs, err := anet.InterfaceAddrsByInterface(ifi)
			if err != nil || addrs == nil {
				addrs = []net.Addr{}
			}
			out = append(out, netmon.Interface{Interface: ifi, AltAddrs: addrs})
		}
		return out, nil
	})
}
