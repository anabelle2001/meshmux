// Package server is a throwaway NetBird management, signal and relay server for the
// integration tests (nix/tests). It has one account with one setup key, lets
// every peer reach every other, and turns a peer named "gateway" into an exit
// node as soon as it registers.
//
// It is a "test" that runs until it is killed, because the helpers NetBird
// offers for starting a server in-process need a *testing.T. Build it with
// `go test -c`; the setup mirrors startManagement in client/embed/embed_test.go.
package server

import (
	"context"
	"crypto/sha256"
	"net"
	"net/netip"
	"os"
	"testing"
	"time"

	"github.com/stretchr/testify/require"
	"go.opentelemetry.io/otel"
	"go.uber.org/mock/gomock"
	"google.golang.org/grpc"

	"github.com/netbirdio/netbird/management/internals/controllers/network_map/controller"
	"github.com/netbirdio/netbird/management/internals/controllers/network_map/update_channel"
	"github.com/netbirdio/netbird/management/internals/controllers/peerliveness/peerlivenesstest"
	"github.com/netbirdio/netbird/management/internals/modules/peers"
	"github.com/netbirdio/netbird/management/internals/modules/peers/ephemeral/manager"
	networkmapdb "github.com/netbirdio/netbird/management/internals/network_map_db"
	networkmapdbfactory "github.com/netbirdio/netbird/management/internals/network_map_db/factory"
	"github.com/netbirdio/netbird/management/internals/server/config"
	nbgrpc "github.com/netbirdio/netbird/management/internals/shared/grpc"
	mgmt "github.com/netbirdio/netbird/management/server"
	"github.com/netbirdio/netbird/management/server/activity"
	nbcache "github.com/netbirdio/netbird/management/server/cache"
	"github.com/netbirdio/netbird/management/server/groups"
	"github.com/netbirdio/netbird/management/server/integrations/integrated_validator/validator"
	"github.com/netbirdio/netbird/management/server/job"
	"github.com/netbirdio/netbird/management/server/permissions"
	"github.com/netbirdio/netbird/management/server/settings"
	"github.com/netbirdio/netbird/management/server/store"
	"github.com/netbirdio/netbird/management/server/telemetry"
	"github.com/netbirdio/netbird/management/server/types"
	relay "github.com/netbirdio/netbird/relay/server"
	"github.com/netbirdio/netbird/route"
	mgmtProto "github.com/netbirdio/netbird/shared/management/proto"
	relayauth "github.com/netbirdio/netbird/shared/relay/auth"
	sigProto "github.com/netbirdio/netbird/shared/signal/proto"
	signal "github.com/netbirdio/netbird/signal/server"
	"github.com/netbirdio/netbird/util"
)

// From store.sql, NetBird's own fixture. The setup key in it is
// A2C8E62B-38F5-4553-B31E-DD66C696CEBB.
const (
	accountID = "bf1c8084-ba50-4ce7-9439-34653001fc3b"
	adminID   = "edafee4e-63fb-11ec-90d6-0242ac120003"
)

func TestServe(t *testing.T) {
	host := os.Getenv("NETBIRD_TEST_HOST") // address the clients use
	if host == "" {
		t.Skip("NETBIRD_TEST_HOST is not set")
	}
	ctx := context.Background()

	signalServer := grpc.NewServer()
	signalImpl, err := signal.NewServer(ctx, otel.Meter(""))
	require.NoError(t, err)
	sigProto.RegisterSignalExchangeServer(signalServer, signalImpl)
	serve(t, signalServer, ":10000")

	const relaySecret = "only for tests"
	secretHash := sha256.Sum256([]byte(relaySecret))
	relayServer, err := relay.NewServer(relay.Config{
		Meter:          otel.Meter(""),
		ExposedAddress: "rel://" + net.JoinHostPort(host, "33080"),
		AuthValidator:  relayauth.NewTimedHMACValidator(secretHash[:]),
	})
	require.NoError(t, err)
	go func() { panic(relayServer.Listen(relay.ListenerConfig{Address: ":33080"})) }()

	cfg := &config.Config{
		Relay: &config.Relay{
			Addresses:      []string{"rel://" + net.JoinHostPort(host, "33080")},
			CredentialsTTL: util.Duration{Duration: 24 * time.Hour},
			Secret:         relaySecret,
		},
		TURNConfig: &config.TURNConfig{},
		Signal:     &config.Host{Proto: "http", URI: net.JoinHostPort(host, "10000")},
		Datadir:    t.TempDir(),
	}
	db, cleanUp, err := store.NewTestStoreFromSQL(ctx, os.Getenv("NETBIRD_TEST_SQL"), cfg.Datadir)
	require.NoError(t, err)
	t.Cleanup(cleanUp)

	events := &activity.InMemoryEventStore{}
	perms := permissions.NewManager(db)
	liveness := peerlivenesstest.NewStarted(t, db)
	peersManager := peers.NewManager(db, perms, liveness)
	jobs := job.NewJobManager(nil, db, peersManager)
	cache, err := nbcache.NewStore(ctx, 100*time.Millisecond, 300*time.Millisecond, 100)
	require.NoError(t, err)
	valid, err := validator.NewIntegratedValidator(ctx, peersManager, nil, events, cache)
	require.NoError(t, err)
	metrics, err := telemetry.NewDefaultAppMetrics(ctx)
	require.NoError(t, err)

	ctrl := gomock.NewController(t)
	mock := settings.NewMockManager(ctrl)
	mock.EXPECT().GetSettings(gomock.Any(), gomock.Any(), gomock.Any()).Return(&types.Settings{}, nil).AnyTimes()
	mock.EXPECT().GetExtraSettings(gomock.Any(), gomock.Any()).Return(&types.ExtraSettings{}, nil).AnyTimes()

	updates := update_channel.NewPeersUpdateManager(metrics)
	mapConfig, err := networkmapdb.NewNetworkMapDBStoreConfig().
		WithKind(store.GetStoreEngineFromEnv()).WithSqliteDataDir(cfg.Datadir).WithPostgresDSNFromSQLStore(db).Finish()
	require.NoError(t, err)
	mapStore, err := networkmapdbfactory.NewNetworkMapDBStore(ctx, mapConfig, valid, mock, nil, metrics.GetMeter())
	require.NoError(t, err)
	maps := controller.NewController(ctx, db, metrics, updates, mgmt.NewAccountRequestBuffer(ctx, db),
		mgmt.MockIntegratedValidator{}, mock, "netbird.test", manager.NewEphemeralManager(db, peersManager), cfg, mapStore)
	accounts, err := mgmt.BuildManager(ctx, cfg, db, maps, jobs, nil, "", events, nil, false, valid, metrics, mock, perms, false, cache, liveness)
	require.NoError(t, err)
	secrets, err := nbgrpc.NewTimeBasedAuthSecretsManager(updates, cfg.TURNConfig, cfg.Relay, mock, groups.NewManagerMock())
	require.NoError(t, err)
	impl, err := nbgrpc.NewServer(cfg, accounts, mock, jobs, secrets, nil, nil, &mgmt.MockIntegratedValidator{}, maps, nil, nil)
	require.NoError(t, err)
	server := grpc.NewServer()
	mgmtProto.RegisterManagementServiceServer(server, impl)
	serve(t, server, ":33073")
	t.Log("serving")

	gateway := ""
	for gateway == "" {
		time.Sleep(time.Second)
		all, err := db.GetAccountPeers(ctx, store.LockingStrengthNone, accountID, "", "", "")
		require.NoError(t, err)
		for _, p := range all {
			if p.Name == "gateway" {
				gateway = p.ID
			}
		}
	}
	// Made by BuildManager, with a policy that lets its members talk to each other.
	all, err := db.GetGroupByName(ctx, store.LockingStrengthNone, accountID, "All")
	require.NoError(t, err)
	// skipAutoApply: offered to the clients, but not switched on for them.
	_, err = accounts.CreateRoute(ctx, accountID, netip.MustParsePrefix("0.0.0.0/0"), route.IPv4Network, nil, gateway, nil,
		"", "gateway-exit", true, 9999, []string{all.ID}, nil, true, adminID, false, true)
	require.NoError(t, err)
	t.Log("gateway is an exit node")
	select {}
}

func serve(t *testing.T, s *grpc.Server, addr string) {
	lis, err := net.Listen("tcp", addr)
	require.NoError(t, err)
	go func() { panic(s.Serve(lis)) }()
}
