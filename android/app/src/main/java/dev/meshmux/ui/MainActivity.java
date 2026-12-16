package dev.meshmux.ui;

import android.Manifest;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.VpnService;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.Menu;
import android.view.View;
import android.widget.TextView;

import androidx.annotation.NonNull;
import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.core.content.ContextCompat;
import androidx.recyclerview.widget.ConcatAdapter;
import androidx.recyclerview.widget.ItemTouchHelper;
import androidx.recyclerview.widget.LinearLayoutManager;
import androidx.recyclerview.widget.RecyclerView;
import androidx.recyclerview.widget.SimpleItemAnimator;

import com.google.android.material.appbar.MaterialToolbar;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.floatingactionbutton.ExtendedFloatingActionButton;
import com.google.android.material.materialswitch.MaterialSwitch;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;

import dev.meshmux.R;
import dev.meshmux.Repository;
import dev.meshmux.core.NativeCore;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.ExitChoice;
import dev.meshmux.model.Profile;
import dev.meshmux.service.MeshMuxVpnService;
import dev.meshmux.service.SystemVpn;

/** The profile list. Also decides when the VPN service runs: whenever any profile isn't Off. */
public final class MainActivity extends BaseActivity implements ProfileAdapter.Callbacks {
    /** Profile id to log in to right away. */
    public static final String EXTRA_LOGIN = "login";
    private static final long POLL_MS = 2000;
    private static final long LOGIN_PAGE_TIMEOUT_MS = 20_000;

    /** The profile whose login page is on its way, or null. */
    private String loggingIn;
    /** The core was asked for that page; before, it wasn't ready. */
    private boolean pageRequested;
    /** The user chose to open the page although the rest of the internet is blocked. */
    private boolean loginEvenIfBlocked;
    /** The profile to log in to once "Block connections without VPN" is off, or null. */
    private String loginWhenUnblocked;

    private Repository repo;
    private ProfileAdapter adapter;
    private TextView nativeBanner, errorBanner, conflictBanner, emptyText, exitText, blockedText;
    private View blockedBanner;
    private MaterialSwitch mainSwitch;
    private DeviceMenu deviceMenu;
    private DnsCard dnsCard;
    /** "Block connections without VPN" is on and nothing carries the blocked traffic. */
    private boolean blocked;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private int polls;
    private final Runnable poll = new Runnable() {
        @Override
        public void run() {
            if (polls++ % 3 == 0) repo.measureLatency(adapter.expanded());
            dnsCard.update();
            repo.refreshStatus();
            updateBlocked();
            handler.postDelayed(this, POLL_MS);
        }
    };

    /** Set when the user declined VPN consent; cleared by their next mode change. */
    private boolean consentDeclined;
    private boolean consentPending;

    private final ActivityResultLauncher<Intent> vpnConsent = registerForActivityResult(
            new ActivityResultContracts.StartActivityForResult(), result -> {
                consentPending = false;
                if (result.getResultCode() == RESULT_OK) {
                    syncService();
                } else {
                    consentDeclined = true;
                    showConsentHelp();
                }
            });

    private final ActivityResultLauncher<String[]> permissions = registerForActivityResult(
            new ActivityResultContracts.RequestMultiplePermissions(), granted -> { });

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_main);
        MaterialToolbar toolbar = findViewById(R.id.toolbar);
        setSupportActionBar(toolbar);
        repo = Repository.get(this);

        RecyclerView list = findViewById(R.id.profile_list);
        list.setLayoutManager(new LinearLayoutManager(this));
        View header = getLayoutInflater().inflate(R.layout.header_main, list, false);
        nativeBanner = header.findViewById(R.id.native_banner);
        errorBanner = header.findViewById(R.id.error_banner);
        conflictBanner = header.findViewById(R.id.conflict_banner);
        emptyText = findViewById(R.id.empty_text);
        exitText = header.findViewById(R.id.exit_text);
        blockedBanner = header.findViewById(R.id.blocked_banner);
        blockedText = header.findViewById(R.id.blocked_text);
        mainSwitch = findViewById(R.id.main_switch);
        deviceMenu = new DeviceMenu(this, repo);
        dnsCard = new DnsCard(this, header.findViewById(R.id.dns_row));
        header.findViewById(R.id.exit_row).setOnClickListener(v -> chooseExitNode());
        header.findViewById(R.id.blocked_fix).setOnClickListener(v -> showBlockedHelp(null, null));
        mainSwitch.setOnClickListener(v -> {
            consentDeclined = false;
            repo.setEnabled(mainSwitch.isChecked());
        });

        adapter = new ProfileAdapter(this);
        list.setAdapter(new ConcatAdapter(new HeaderAdapter(header), adapter));
        // Status refreshes every POLL_MS; without this every card fades each time.
        ((SimpleItemAnimator) list.getItemAnimator()).setSupportsChangeAnimations(false);
        new ItemTouchHelper(new ItemTouchHelper.SimpleCallback(ItemTouchHelper.UP | ItemTouchHelper.DOWN, 0) {
            @Override
            public int getMovementFlags(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder vh) {
                return vh instanceof ProfileAdapter.Holder ? super.getMovementFlags(rv, vh) : 0;
            }

            @Override
            public boolean canDropOver(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder from,
                    @NonNull RecyclerView.ViewHolder to) {
                return to instanceof ProfileAdapter.Holder;
            }

            @Override
            public boolean onMove(RecyclerView rv, RecyclerView.ViewHolder from, RecyclerView.ViewHolder to) {
                adapter.moveVisual(from.getBindingAdapterPosition(), to.getBindingAdapterPosition());
                return true;
            }

            @Override
            public void onSwiped(RecyclerView.ViewHolder vh, int direction) {
            }

            @Override
            public void clearView(RecyclerView rv, RecyclerView.ViewHolder vh) {
                super.clearView(rv, vh);
                adapter.commitDrag();
            }
        }).attachToRecyclerView(list);

        ExtendedFloatingActionButton add = findViewById(R.id.add_profile);
        add.setOnClickListener(v -> startActivity(new Intent(this, EditProfileActivity.class)));

        errorBanner.setOnClickListener(v -> repo.postError(null));

        if (!NativeCore.isAvailable()) {
            nativeBanner.setText(getString(R.string.native_missing, NativeCore.error()));
            nativeBanner.setVisibility(View.VISIBLE);
        }

        repo.profiles().observe(this, profiles -> {
            adapter.setProfiles(profiles);
            emptyText.setVisibility(profiles.isEmpty() ? View.VISIBLE : View.GONE);
            updateConflicts();
            updateExit();
            syncService();
        });
        repo.enabled().observe(this, on -> {
            mainSwitch.setChecked(on);
            adapter.setEnabled(on);
            syncService();
            updateBlocked();
        });
        repo.exitNode().observe(this, x -> updateExit());
        repo.status().observe(this, s -> {
            adapter.setStatus(s);
            continueLogin(s);
            updateConflicts();
            updateExit();
            updateBlocked();
        });
        repo.loginPage().observe(this, this::openLoginPage);
        repo.error().observe(this, e -> {
            errorBanner.setText(e);
            errorBanner.setVisibility(e == null ? View.GONE : View.VISIBLE);
        });

        List<String> missing = new ArrayList<>();
        if (Build.VERSION.SDK_INT >= 33) missing.add(Manifest.permission.POST_NOTIFICATIONS);
        // Without it, devices on the same Wi-Fi are only reached through a relay.
        if (Build.VERSION.SDK_INT >= 37) missing.add(Manifest.permission.ACCESS_LOCAL_NETWORK);
        missing.removeIf(x -> ContextCompat.checkSelfPermission(this, x) == PackageManager.PERMISSION_GRANTED);
        if (savedInstanceState == null && !missing.isEmpty()) permissions.launch(missing.toArray(new String[0]));
    }

    @Override
    protected void onPostCreate(Bundle savedInstanceState) {
        super.onPostCreate(savedInstanceState);
        if (savedInstanceState == null) onNewIntent(getIntent());
    }

    @Override
    public boolean onCreateOptionsMenu(Menu menu) {
        addScreen(menu, R.string.settings, SettingsActivity.class);
        addScreen(menu, R.string.logs, LogsActivity.class);
        addScreen(menu, R.string.connection_check, ConnectionCheckActivity.class);
        return true;
    }

    private void addScreen(Menu menu, int title, Class<?> screen) {
        menu.add(title).setOnMenuItemClickListener(i -> {
            startActivity(new Intent(this, screen));
            return true;
        });
    }

    @Override
    protected void onStart() {
        super.onStart();
        syncService();
        handler.post(poll);
    }

    @Override
    protected void onStop() {
        handler.removeCallbacks(poll);
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        dnsCard.close();
        super.onDestroy();
    }

    /** Starts the service if any profile is on (asking for VPN consent first), stops it if none is. */
    private void syncService() {
        if (!repo.anyActive()) {
            if (repo.isServiceRunning()) MeshMuxVpnService.stop(this);
            return;
        }
        if (repo.isServiceRunning() || consentPending || consentDeclined) return;
        if (!NativeCore.isAvailable()) return; // banner already explains
        Intent consent = VpnService.prepare(this);
        if (consent != null) {
            consentPending = true;
            vpnConsent.launch(consent);
        } else {
            MeshMuxVpnService.start(this);
        }
    }

    private void updateConflicts() {
        CoreStatus s = repo.status().getValue();
        if (s == null || s.conflicts.isEmpty()) {
            conflictBanner.setVisibility(View.GONE);
            return;
        }
        // A pair usually clashes in several ways at once; the fix is the same, so say it once.
        Set<String> lines = new LinkedHashSet<>();
        for (CoreStatus.Conflict c : s.conflicts) {
            // Overlapping ranges are harmless until two devices share an address.
            if (!"peer_addresses".equals(c.reason)) continue;
            lines.add(getString(R.string.conflict_text, nameOf(c.winner), nameOf(c.loser)));
        }
        conflictBanner.setText(String.join("\n\n", lines));
        conflictBanner.setVisibility(lines.isEmpty() ? View.GONE : View.VISIBLE);
    }

    // ---- exit node ----

    private void updateExit() {
        ExitChoice x = repo.exitNode().getValue();
        if (x == null) {
            exitText.setText(R.string.exit_none);
            return;
        }
        CoreStatus s = repo.status().getValue();
        CoreStatus.Exit state = s == null ? null : s.exit;
        CoreStatus.ProfileStatus network = s == null ? null : s.get(x.profile);
        boolean offline = network != null && Boolean.FALSE.equals(network.exitOnline(x.node));
        boolean gone = network != null && network.connected() && (offline || state != null && !state.offered);
        int text;
        if (state == null || !state.active && !state.blocked) text = R.string.exit_waiting;
        else if (gone) text = R.string.exit_gone;
        else text = state.active ? R.string.exit_via : R.string.exit_blocked;
        exitText.setText(getString(text, x.name, nameOf(x.profile)));
    }

    private void chooseExitNode() {
        List<ExitChoice> choices = new ArrayList<>();
        List<CharSequence> labels = new ArrayList<>();
        choices.add(null);
        labels.add(getString(R.string.exit_option_none));
        ExitChoice current = repo.exitNode().getValue();
        int checked = 0;
        CoreStatus s = repo.status().getValue();
        List<Profile> ps = repo.profiles().getValue();
        if (s != null && ps != null) {
            for (Profile p : ps) {
                CoreStatus.ProfileStatus st = s.get(p.id);
                if (st == null) continue;
                for (CoreStatus.ExitNode x : st.exitNodes) {
                    if (current != null && current.profile.equals(p.id) && current.node.equals(x.id)) checked = choices.size();
                    choices.add(new ExitChoice(p.id, x.id, x.name));
                    String label = getString(R.string.exit_via, x.name, p.displayName());
                    Boolean online = st.exitOnline(x.id);
                    labels.add(online == null ? label
                            : getString(R.string.exit_via, label, getString(online ? R.string.online : R.string.offline)));
                }
            }
        }
        if (current != null && checked == 0) { // its network isn't connected; keep it selectable
            checked = choices.size();
            choices.add(current);
            labels.add(getString(R.string.exit_via, current.name, nameOf(current.profile)));
        }
        MaterialAlertDialogBuilder b = new MaterialAlertDialogBuilder(this).setTitle(R.string.exit_node);
        if (choices.size() == 1) {
            b.setMessage(R.string.exit_no_options).setPositiveButton(android.R.string.ok, null).show();
            return;
        }
        b.setSingleChoiceItems(labels.toArray(new CharSequence[0]), checked, (dialog, which) -> {
            repo.setExitNode(choices.get(which));
            dialog.dismiss();
        }).show();
    }

    // ---- Android's own VPN switches ----

    private void updateBlocked() {
        CoreStatus s = repo.status().getValue();
        // An exit node takes all traffic, whether or not it is connected yet.
        boolean exit = s != null && s.exit != null && (s.exit.active || s.exit.blocked);
        blocked = !exit && SystemVpn.blocksOtherTraffic();
        blockedBanner.setVisibility(blocked ? View.VISIBLE : View.GONE);
        blockedText.setText(repo.anyActive() ? R.string.blocked_text : R.string.blocked_text_off);
        if (!blocked && loginWhenUnblocked != null) {
            String id = loginWhenUnblocked;
            loginWhenUnblocked = null;
            startLogin(id, false);
        }
    }

    /**
     * Walks through turning off "Block connections without VPN".
     *
     * @param profile to log in to afterwards, or null
     * @param anyway opens its login page in spite of the block
     */
    private void showBlockedHelp(String profile, Runnable anyway) {
        String steps = getString(R.string.blocked_steps);
        MaterialAlertDialogBuilder b = new MaterialAlertDialogBuilder(this)
                .setTitle(R.string.blocked_title)
                .setMessage(profile == null ? steps : getString(R.string.blocked_login_steps) + steps)
                .setPositiveButton(R.string.open_vpn_settings, (d, w) -> {
                    loginWhenUnblocked = profile;
                    SystemVpn.openSettings(this);
                });
        if (profile != null) b.setNeutralButton(R.string.login_anyway, (d, w) -> anyway.run());
        b.show();
    }

    private void showConsentHelp() {
        new MaterialAlertDialogBuilder(this)
                .setMessage(R.string.vpn_consent_declined)
                .setPositiveButton(R.string.try_again, (d, w) -> {
                    consentDeclined = false;
                    syncService();
                })
                .setNeutralButton(R.string.vpn_settings, (d, w) -> {
                    consentDeclined = false; // ask again on return
                    SystemVpn.openSettings(this);
                })
                .show();
    }

    private String nameOf(String id) {
        List<Profile> ps = repo.profiles().getValue();
        if (ps != null) for (Profile p : ps) if (p.id.equals(id)) return p.displayName();
        return id;
    }

    // ---- adapter callbacks ----

    @Override
    public void onModeChanged(Profile p, String mode) {
        consentDeclined = false;
        repo.setMode(p.id, mode);
    }

    @Override
    public void onMove(int from, int to) {
        repo.move(from, to);
    }

    @Override
    public void onEdit(Profile p) {
        startActivity(new Intent(this, EditProfileActivity.class).putExtra(EditProfileActivity.EXTRA_ID, p.id));
    }

    @Override
    public void onLogin(Profile p) {
        updateBlocked();
        if (blocked) showBlockedHelp(p.id, () -> startLogin(p.id, true));
        else startLogin(p.id, false);
    }

    private void startLogin(String id, boolean evenIfBlocked) {
        loggingIn = id;
        loginEvenIfBlocked = evenIfBlocked;
        pageRequested = false;
        continueLogin(repo.status().getValue());
    }

    /** Asks for the login page once the profile wants one; it may have just been turned on. */
    private void continueLogin(CoreStatus s) {
        CoreStatus.ProfileStatus st = loggingIn == null || s == null ? null : s.get(loggingIn);
        if (st == null || pageRequested) return;
        if (st.connected()) loggingIn = null; // no login needed after all
        if (!st.needsLogin()) return;
        String id = loggingIn;
        pageRequested = true;
        repo.login(id);
        handler.postDelayed(() -> {
            if (!id.equals(loggingIn)) return;
            loggingIn = null;
            repo.postError(getString(R.string.login_no_page));
        }, LOGIN_PAGE_TIMEOUT_MS);
    }

    private void openLoginPage(Repository.LoginPage page) {
        if (page == null || !page.take() || !page.profile.equals(loggingIn)) return;
        loggingIn = null;
        // Some systems turn the block on just when the VPN is first allowed.
        updateBlocked();
        Runnable open = () -> Browser.openLogin(this, page.url, page.code);
        if (blocked && !loginEvenIfBlocked) showBlockedHelp(page.profile, open);
        else open.run();
    }

    /** From the login notification. */
    @Override
    protected void onNewIntent(@NonNull Intent intent) {
        super.onNewIntent(intent);
        String id = intent.getStringExtra(EXTRA_LOGIN);
        Profile p = id == null ? null : repo.find(id);
        if (p != null) onLogin(p);
    }

    @Override
    public void onDevice(Profile p, CoreStatus.Device d) {
        deviceMenu.show(p, d);
    }

    @Override
    public void onCollision(Profile p, CoreStatus.Device d) {
        deviceMenu.showCollision(p, d, null);
    }

    @Override
    public void onExpanded(Profile p) {
        repo.measureLatency(Collections.singleton(p.id));
    }
}
