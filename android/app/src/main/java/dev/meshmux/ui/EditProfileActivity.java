package dev.meshmux.ui;

import android.os.Build;
import android.os.Bundle;
import android.text.Editable;
import android.text.TextWatcher;
import android.view.View;
import android.widget.ImageView;
import android.widget.TextView;

import com.google.android.material.appbar.MaterialToolbar;
import com.google.android.material.button.MaterialButton;
import com.google.android.material.button.MaterialButtonToggleGroup;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;
import com.google.android.material.textfield.TextInputEditText;
import com.google.android.material.textfield.TextInputLayout;

import java.util.ArrayList;
import java.util.List;

import dev.meshmux.R;
import dev.meshmux.Repository;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.Labels;
import dev.meshmux.model.Profile;

/** Adds a profile (no EXTRA_ID) or edits one. The kind is fixed once the profile exists. */
public final class EditProfileActivity extends BaseActivity {
    public static final String EXTRA_ID = "id";

    private Repository repo;
    private Profile profile;
    private boolean isNew;
    /** True once the user typed in the label field; until then it follows the name. */
    private boolean labelEdited;
    private boolean settingLabel;

    private MaterialButtonToggleGroup kindGroup;
    private TextInputLayout nameLayout, labelLayout, hostnameLayout;
    private TextInputEditText name, label, hostname, managementUrl, setupKey, controlUrl, authKey;
    private View netbirdFields, tailscaleFields;
    private TextView example;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_edit_profile);
        MaterialToolbar toolbar = findViewById(R.id.toolbar);
        setSupportActionBar(toolbar);
        toolbar.setNavigationOnClickListener(v -> finish());
        repo = Repository.get(this);

        String id = getIntent().getStringExtra(EXTRA_ID);
        profile = id == null ? null : repo.find(id);
        isNew = profile == null;
        if (isNew) {
            profile = repo.newProfile(Profile.KIND_NETBIRD);
            profile.hostname = defaultHostname();
        }
        setTitle(isNew ? R.string.title_add : R.string.title_edit);

        kindGroup = findViewById(R.id.kind);
        nameLayout = findViewById(R.id.name_layout);
        labelLayout = findViewById(R.id.label_layout);
        hostnameLayout = findViewById(R.id.hostname_layout);
        name = findViewById(R.id.name);
        label = findViewById(R.id.label);
        hostname = findViewById(R.id.hostname);
        managementUrl = findViewById(R.id.management_url);
        setupKey = findViewById(R.id.setup_key);
        controlUrl = findViewById(R.id.control_url);
        authKey = findViewById(R.id.auth_key);
        netbirdFields = findViewById(R.id.netbird_fields);
        tailscaleFields = findViewById(R.id.tailscale_fields);
        example = findViewById(R.id.example);
        MaterialButton save = findViewById(R.id.save);
        MaterialButton delete = findViewById(R.id.delete);

        if (savedInstanceState == null) {
            name.setText(profile.name);
            setLabelText(profile.label);
            hostname.setText(profile.hostname);
            managementUrl.setText(profile.managementUrl);
            setupKey.setText(profile.setupKey);
            controlUrl.setText(profile.controlUrl);
            authKey.setText(profile.authKey);
            kindGroup.check(profile.isNetbird() ? R.id.kind_netbird : R.id.kind_tailscale);
        } else {
            profile.kind = savedInstanceState.getString("kind", profile.kind);
        }
        labelEdited = !isNew || (savedInstanceState != null && savedInstanceState.getBoolean("labelEdited"));
        for (int i = 0; i < kindGroup.getChildCount(); i++) kindGroup.getChildAt(i).setEnabled(isNew);
        kindGroup.addOnButtonCheckedListener((g, checkedId, checked) -> {
            if (!checked) return;
            profile.kind = checkedId == R.id.kind_tailscale ? Profile.KIND_TAILSCALE : Profile.KIND_NETBIRD;
            refresh();
        });

        name.addTextChangedListener(new Watcher(() -> {
            if (!labelEdited) setLabelText(Labels.fromName(text(name)));
        }));
        label.addTextChangedListener(new Watcher(() -> {
            if (!settingLabel) labelEdited = true;
            refresh();
        }));

        repo.status().observe(this, s -> showAccount());
        save.setOnClickListener(v -> save());
        delete.setVisibility(isNew ? View.GONE : View.VISIBLE);
        delete.setOnClickListener(v -> confirmDelete());
        refresh();
    }

    @Override
    protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        out.putString("kind", profile.kind);
        out.putBoolean("labelEdited", labelEdited);
    }

    private void setLabelText(String s) {
        settingLabel = true;
        label.setText(s);
        settingLabel = false;
    }

    private void refresh() {
        boolean nb = profile.isNetbird();
        netbirdFields.setVisibility(nb ? View.VISIBLE : View.GONE);
        tailscaleFields.setVisibility(nb ? View.GONE : View.VISIBLE);
        String l = text(label);
        example.setText(getString(R.string.qualified_example, Labels.qualifiedExample(profile.kind, l)));
        labelLayout.setError(labelError(l));
    }

    /** Who this device belongs to on the network, and how it got in: by SSO or with a key. */
    private void showAccount() {
        Profile now = isNew ? null : repo.find(profile.id);
        boolean known = now != null && now.sso != null;
        findViewById(R.id.account).setVisibility(known ? View.VISIBLE : View.GONE);
        findViewById(R.id.keys_help).setVisibility(known ? View.GONE : View.VISIBLE);
        TextInputLayout key = findViewById(profile.isNetbird() ? R.id.setup_key_layout : R.id.auth_key_layout);
        key.setHelperText(known && now.sso ? getString(R.string.key_unused) : null);
        if (!known) return;
        profile.account = now.account;
        profile.sso = now.sso;

        CoreStatus status = repo.status().getValue();
        CoreStatus.ProfileStatus s = status == null ? null : status.get(profile.id);
        boolean connected = s != null && s.connected();
        boolean loggedOut = s != null && s.needsLogin();
        int how = now.sso ? (loggedOut ? R.string.account_sso_expired : R.string.account_sso)
                : profile.isNetbird() ? R.string.account_setup_key : R.string.account_auth_key;
        this.<TextView>findViewById(R.id.account_how).setText(how);
        this.<ImageView>findViewById(R.id.account_icon).setImageResource(now.sso ? R.drawable.ic_person : R.drawable.ic_key);
        List<String> lines = new ArrayList<>();
        if (now.account != null && !now.account.isEmpty()) lines.add(now.account);
        if (connected && s.address != null) lines.add(getString(R.string.account_address, s.address));
        TextView who = findViewById(R.id.account_who);
        who.setText(String.join("\n", lines));
        who.setVisibility(lines.isEmpty() ? View.GONE : View.VISIBLE);
    }

    private String labelError(String l) {
        if (l.isEmpty()) return null; // reported on save
        if (!Labels.isValid(l)) return getString(R.string.error_label_invalid);
        if (repo.labelTaken(profile.kind, l, profile.id)) return getString(R.string.error_label_taken);
        return null;
    }

    private void save() {
        String l = text(label);
        String err = l.isEmpty() ? getString(R.string.error_label_required) : labelError(l);
        labelLayout.setError(err);
        String n = text(name);
        nameLayout.setError(n.isEmpty() ? getString(R.string.error_name_required) : null);
        if (err != null || n.isEmpty()) return;

        profile.name = n;
        profile.label = l;
        profile.hostname = text(hostname);
        if (profile.isNetbird()) {
            String url = text(managementUrl);
            profile.managementUrl = url.isEmpty() ? Profile.DEFAULT_MANAGEMENT_URL : url;
            profile.setupKey = text(setupKey);
        } else {
            profile.controlUrl = text(controlUrl);
            profile.authKey = text(authKey);
        }
        repo.save(profile);
        finish();
    }

    private void confirmDelete() {
        new MaterialAlertDialogBuilder(this)
                .setTitle(getString(R.string.delete_title, profile.displayName()))
                .setMessage(R.string.delete_message)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.delete, (d, w) -> {
                    repo.delete(profile.id);
                    finish();
                })
                .show();
    }

    private static String defaultHostname() {
        String model = Build.MODEL == null ? "android" : Build.MODEL;
        String h = Labels.fromName(model);
        return h.isEmpty() ? "android" : h;
    }

    private static String text(TextInputEditText t) {
        return t.getText() == null ? "" : t.getText().toString().trim();
    }

    private static final class Watcher implements TextWatcher {
        private final Runnable r;

        Watcher(Runnable r) {
            this.r = r;
        }

        @Override
        public void beforeTextChanged(CharSequence s, int a, int b, int c) {
        }

        @Override
        public void onTextChanged(CharSequence s, int a, int b, int c) {
        }

        @Override
        public void afterTextChanged(Editable s) {
            r.run();
        }
    }
}
