package dev.meshmux.ui;

import android.Manifest;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.VpnService;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.View;
import android.widget.TextView;

import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.appcompat.app.AppCompatActivity;
import androidx.core.content.ContextCompat;
import androidx.recyclerview.widget.ItemTouchHelper;
import androidx.recyclerview.widget.LinearLayoutManager;
import androidx.recyclerview.widget.RecyclerView;

import com.google.android.material.appbar.MaterialToolbar;
import com.google.android.material.floatingactionbutton.ExtendedFloatingActionButton;

import java.util.List;

import dev.meshmux.R;
import dev.meshmux.Repository;
import dev.meshmux.core.NativeCore;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.Profile;
import dev.meshmux.service.MeshMuxVpnService;

/** The profile list. Also decides when the VPN service runs: whenever any profile isn't Off. */
public final class MainActivity extends AppCompatActivity implements ProfileAdapter.Callbacks {
    private static final long POLL_MS = 2000;

    private Repository repo;
    private ProfileAdapter adapter;
    private TextView nativeBanner, errorBanner, conflictBanner, emptyText;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Runnable poll = new Runnable() {
        @Override
        public void run() {
            repo.refreshStatus();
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
                    repo.postError(getString(R.string.vpn_consent_declined));
                }
            });

    private final ActivityResultLauncher<String> notificationPermission = registerForActivityResult(
            new ActivityResultContracts.RequestPermission(), granted -> { });

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_main);
        MaterialToolbar toolbar = findViewById(R.id.toolbar);
        setSupportActionBar(toolbar);
        repo = Repository.get(this);

        nativeBanner = findViewById(R.id.native_banner);
        errorBanner = findViewById(R.id.error_banner);
        conflictBanner = findViewById(R.id.conflict_banner);
        emptyText = findViewById(R.id.empty_text);

        RecyclerView list = findViewById(R.id.profile_list);
        list.setLayoutManager(new LinearLayoutManager(this));
        adapter = new ProfileAdapter(this);
        list.setAdapter(adapter);
        new ItemTouchHelper(new ItemTouchHelper.SimpleCallback(ItemTouchHelper.UP | ItemTouchHelper.DOWN, 0) {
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
            syncService();
        });
        repo.status().observe(this, s -> {
            adapter.setStatus(s);
            updateConflicts();
        });
        repo.loginUrls().observe(this, adapter::setLoginUrls);
        repo.error().observe(this, e -> {
            errorBanner.setText(e);
            errorBanner.setVisibility(e == null ? View.GONE : View.VISIBLE);
        });

        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(this,
                Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS);
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        handler.post(poll);
    }

    @Override
    protected void onStop() {
        handler.removeCallbacks(poll);
        super.onStop();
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
        StringBuilder sb = new StringBuilder();
        for (CoreStatus.Conflict c : s.conflicts) {
            if (sb.length() > 0) sb.append("\n\n");
            sb.append(getString(R.string.conflict_text, nameOf(c.winner), nameOf(c.loser),
                    describeReason(c), nameOf(c.loser)));
        }
        conflictBanner.setText(sb);
        conflictBanner.setVisibility(View.VISIBLE);
    }

    private String describeReason(CoreStatus.Conflict c) {
        String kind = c.reasonKind == null ? "?" : c.reasonKind.replace('_', ' ');
        return c.reasonDetail.isEmpty() ? kind : kind + " (" + c.reasonDetail + ")";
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
    public void onLogin(Profile p, String url) {
        Browser.open(this, url);
    }
}
