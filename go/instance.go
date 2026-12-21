package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"

	"meshmux.dev/go/internal/memtun"
)

// config is the JSON given to mmgo_new.
type config struct {
	Kind     string `json:"kind"`
	StateDir string `json:"state_dir"`
	Hostname string `json:"hostname"`
	MTU      int    `json:"mtu"`

	// NetBird
	ManagementURL string `json:"management_url"`
	SetupKey      string `json:"setup_key"`

	// Tailscale
	ControlURL string `json:"control_url"`
	AuthKey    string `json:"auth_key"`
}

const (
	defaultMTU           = 1280
	defaultManagementURL = "https://api.netbird.io:443"
	defaultHostname      = "meshmux"
)

// backend is one overlay client. start returns quickly and connects in the
// background; stop and logout block until the client has shut down.
type backend interface {
	start() error
	stop() error
	logout() error
	// login answers instance.login; see there. It starts the client if needed.
	login() error
	// poke makes a running client pick up a changed instance.exitNode soon.
	poke()
}

type instance struct {
	h    uint64
	cfg  config
	pipe *memtun.Pipe
	be   backend

	// opMu serializes start, stop and logout.
	opMu sync.Mutex

	evMu      sync.Mutex
	lastState string
	lastURL   string
	lastNet   string

	// exitNode is the wanted exit node's ID, or "" for none. Backends apply
	// it whenever they are connected and it isn't in effect.
	exitNode atomic.Value // string

	// loginWanted is set from a login request until its login_url event.
	loginWanted atomic.Bool
}

func (i *instance) wantedExitNode() string {
	id, _ := i.exitNode.Load().(string)
	return id
}

func (i *instance) setExitNode(id string) error {
	i.exitNode.Store(id)
	i.be.poke()
	return nil
}

var (
	nextHandle atomic.Uint64
	instances  sync.Map // uint64 -> *instance

	lastErrMu  sync.Mutex
	lastErrMsg *string
)

func setLastError(msg string) {
	lastErrMu.Lock()
	lastErrMsg = &msg
	lastErrMu.Unlock()
}

func lastError() (string, bool) {
	lastErrMu.Lock()
	defer lastErrMu.Unlock()
	if lastErrMsg == nil {
		return "", false
	}
	return *lastErrMsg, true
}

// debug is set by MESHMUX_GO_DEBUG=1 and turns on the clients' verbose logs.
var debug bool

func initProcess() {
	debug = os.Getenv("MESHMUX_GO_DEBUG") == "1"
	log.SetPrefix("meshmux-go: ")
	initUnderlay()
	initNetBirdProcess()
}

func newInstance(raw string) (uint64, error) {
	var cfg config
	dec := json.NewDecoder(strings.NewReader(raw))
	if err := dec.Decode(&cfg); err != nil {
		return 0, fmt.Errorf("config_json: %w", err)
	}
	if cfg.StateDir == "" {
		return 0, errors.New("config_json: state_dir is required")
	}
	if err := os.MkdirAll(cfg.StateDir, 0o700); err != nil {
		return 0, fmt.Errorf("state_dir: %w", err)
	}
	ensureScratchDirs(cfg.StateDir)
	if cfg.MTU == 0 {
		cfg.MTU = defaultMTU
	}
	if cfg.MTU < 576 || cfg.MTU > 65535 {
		return 0, fmt.Errorf("config_json: mtu %d out of range", cfg.MTU)
	}
	if cfg.Hostname == "" {
		cfg.Hostname = defaultHostname
	}
	if !initialized.Load() {
		// Not fatal, but events and packets would go nowhere.
		initialized.Store(true)
		initProcess()
	}

	inst := &instance{h: nextHandle.Add(1), cfg: cfg}
	inst.pipe = memtun.NewPipe(cfg.MTU, memtun.DefaultQueueLen, func(pkt []byte) {
		deliverPacket(inst.h, pkt)
	})
	switch cfg.Kind {
	case "tailscale":
		inst.be = newTailscale(inst)
	case "netbird":
		if cfg.ManagementURL == "" {
			inst.cfg.ManagementURL = defaultManagementURL
		}
		inst.be = newNetBird(inst)
	default:
		return 0, fmt.Errorf("config_json: unknown kind %q", cfg.Kind)
	}
	instances.Store(inst.h, inst)
	return inst.h, nil
}

func lookup(h uint64) *instance {
	v, ok := instances.Load(h)
	if !ok {
		return nil
	}
	return v.(*instance)
}

func withInstance(h uint64, f func(*instance) error) error {
	inst := lookup(h)
	if inst == nil {
		return fmt.Errorf("unknown handle %d", h)
	}
	return f(inst)
}

func freeInstance(h uint64) {
	v, ok := instances.LoadAndDelete(h)
	if !ok {
		return
	}
	inst := v.(*instance)
	if err := inst.stop(); err != nil {
		log.Printf("handle %d: stop on free: %v", h, err)
	}
}

func (i *instance) start() error {
	i.opMu.Lock()
	defer i.opMu.Unlock()
	return i.be.start()
}

func (i *instance) stop() error {
	i.opMu.Lock()
	defer i.opMu.Unlock()
	err := i.be.stop()
	i.pipe.Drain()
	i.evMu.Lock()
	i.lastNet = "" // a restart reports the network again
	i.evMu.Unlock()
	return err
}

// notDeregistered wraps the reason why a server still lists a device that has
// forgotten its identity. nil stays nil.
func notDeregistered(err error) error {
	if err == nil {
		return nil
	}
	return fmt.Errorf("the network's server couldn't be told, so it still lists this device: %w", err)
}

func (i *instance) logout() error {
	i.opMu.Lock()
	defer i.opMu.Unlock()
	err := i.be.logout()
	i.pipe.Drain()
	i.evMu.Lock()
	i.lastNet = ""
	i.evMu.Unlock()
	return err
}

// ifName is the interface name this instance uses inside its client. It only
// has to be unique within the process.
func (i *instance) ifName() string { return fmt.Sprintf("mm%d", i.h) }

func (i *instance) logf(format string, args ...any) {
	log.Printf("[%d %s] %s", i.h, i.cfg.Kind, fmt.Sprintf(format, args...))
}

func (i *instance) emit(v any) {
	b, err := json.Marshal(v)
	if err != nil {
		i.logf("marshal event: %v", err)
		return
	}
	deliverEvent(i.h, b)
}

type stateEvent struct {
	Type  string `json:"type"`
	State string `json:"state"`
	Error string `json:"error,omitempty"`
}

// setState emits a state event unless it repeats the previous one. A new
// "needs_login" forgets the last login URL so it is sent again.
func (i *instance) setState(state string) {
	i.evMu.Lock()
	if i.lastState == state {
		i.evMu.Unlock()
		return
	}
	i.lastState = state
	if state != "needs_login" {
		i.lastURL = ""
	}
	i.evMu.Unlock()
	i.emit(stateEvent{Type: "state", State: state})
}

func (i *instance) setError(err error) {
	i.evMu.Lock()
	i.lastState = "error"
	i.lastURL = ""
	i.evMu.Unlock()
	i.logf("error: %v", err)
	i.emit(stateEvent{Type: "state", State: "error", Error: err.Error()})
}

// loginURL reports where to log in; code is what the page should show, if
// the network uses codes. It answers a pending login request, if there is one,
// and returns whether it did. Without one, repeats are dropped.
func (i *instance) loginURL(url, code string) bool {
	if url == "" {
		return false
	}
	requested := i.loginWanted.Swap(false)
	i.evMu.Lock()
	if url == i.lastURL && !requested {
		i.evMu.Unlock()
		return false
	}
	i.lastURL = url
	i.evMu.Unlock()
	i.setState("needs_login")
	i.emit(struct {
		Type      string `json:"type"`
		URL       string `json:"url"`
		Code      string `json:"code,omitempty"`
		Requested bool   `json:"requested"`
	}{"login_url", url, code, requested})
	return requested
}

// loginPageOver reports that the last login page is of no use any more.
func (i *instance) loginPageOver() {
	i.evMu.Lock()
	i.lastURL = ""
	i.evMu.Unlock()
	i.emit(map[string]any{"type": "login_url", "url": "", "requested": false})
}

// login is called when the user wants to log in now. A login_url event with
// requested=true follows, whose page hasn't been given out this way before
// (a code can be used only once, even if the login was then cancelled).
func (i *instance) login() error {
	i.opMu.Lock()
	defer i.opMu.Unlock()
	i.loginWanted.Store(true)
	return i.be.login()
}

func (i *instance) network(n *network) {
	n.normalize()
	b, err := json.Marshal(n)
	if err != nil {
		return
	}
	i.evMu.Lock()
	if string(b) == i.lastNet {
		i.evMu.Unlock()
		return
	}
	i.lastNet = string(b)
	i.evMu.Unlock()
	i.emit(struct {
		Type    string          `json:"type"`
		Network json.RawMessage `json:"network"`
	}{"network", b})
}

// ensureScratchDirs gives libraries somewhere to write when the process has
// no HOME, XDG_CACHE_HOME or usable TMPDIR, as on Android. Without it
// Tailscale's logpolicy panics ("no safe place found to store log state")
// and takes the whole app down. The directories are shared by all
// instances and sit next to the per-profile state directories.
func ensureScratchDirs(stateDir string) {
	base := filepath.Join(filepath.Dir(filepath.Clean(stateDir)), ".go-scratch")
	for env, sub := range map[string]string{"XDG_CACHE_HOME": "cache", "TMPDIR": "tmp", "HOME": "home"} {
		if dir := os.Getenv(env); dir != "" {
			if st, err := os.Stat(dir); err == nil && st.IsDir() {
				continue
			}
		}
		dir := filepath.Join(base, sub)
		if err := os.MkdirAll(dir, 0o700); err == nil {
			os.Setenv(env, dir)
		}
	}
}
