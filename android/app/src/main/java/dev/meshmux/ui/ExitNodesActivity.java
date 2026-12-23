package dev.meshmux.ui;

import android.annotation.SuppressLint;
import android.os.Bundle;
import android.view.LayoutInflater;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.ImageView;
import android.widget.TextView;
import android.widget.Toast;

import androidx.annotation.NonNull;
import androidx.recyclerview.widget.ItemTouchHelper;
import androidx.recyclerview.widget.LinearLayoutManager;
import androidx.recyclerview.widget.RecyclerView;

import com.google.android.material.appbar.MaterialToolbar;
import com.google.android.material.button.MaterialButton;
import com.google.android.material.button.MaterialButtonToggleGroup;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

import dev.meshmux.R;
import dev.meshmux.Repository;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.ExitChoice;
import dev.meshmux.model.ExitPolicy;
import dev.meshmux.model.Profile;
import dev.meshmux.service.SystemVpn;

/**
 * Exit node manager:
 * - Top radio: Disabled | On | Always On (disabled with info box if Android Always-on VPN is active)
 * - Ordered "Enabled" sequence (first online node is active), drag-reorderable via drag handle
 * - "Disabled" section of offered exit nodes; clicking moves to top of Enabled or to Disabled.
 */
public final class ExitNodesActivity extends BaseActivity {
    private Repository repo;
    private MaterialButtonToggleGroup modeGroup;
    private MaterialButton btnDisabled, btnOn, btnAlwaysOn;
    private TextView modeDesc;
    private View alwaysOnCard;
    private Adapter adapter;
    private ItemTouchHelper touchHelper;
    private boolean bindingMode;
    private boolean dragging;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_exit_nodes);
        this.<MaterialToolbar>findViewById(R.id.toolbar).setNavigationOnClickListener(v -> finish());
        repo = Repository.get(this);

        modeGroup = findViewById(R.id.exit_mode_group);
        btnDisabled = findViewById(R.id.exit_mode_disabled);
        btnOn = findViewById(R.id.exit_mode_on);
        btnAlwaysOn = findViewById(R.id.exit_mode_always_on);
        modeDesc = findViewById(R.id.exit_mode_desc);
        alwaysOnCard = findViewById(R.id.always_on_info_card);
        findViewById(R.id.open_vpn_settings).setOnClickListener(v -> SystemVpn.openSettings(this));

        modeGroup.addOnButtonCheckedListener((group, checkedId, isChecked) -> {
            if (bindingMode || !isChecked) return;
            String mode = checkedId == R.id.exit_mode_always_on ? ExitPolicy.MODE_ALWAYS_ON
                    : checkedId == R.id.exit_mode_on ? ExitPolicy.MODE_ON : ExitPolicy.MODE_DISABLED;
            repo.setExitPolicy(repo.currentExitPolicy().withMode(mode));
        });

        RecyclerView list = findViewById(R.id.exit_nodes_list);
        list.setLayoutManager(new LinearLayoutManager(this));
        adapter = new Adapter();
        list.setAdapter(adapter);

        touchHelper = new ItemTouchHelper(new ItemTouchHelper.SimpleCallback(ItemTouchHelper.UP | ItemTouchHelper.DOWN, 0) {
            @Override
            public boolean isLongPressDragEnabled() {
                return false; // drag exclusively via the drag handle
            }

            @Override
            public int getMovementFlags(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder vh) {
                if (vh instanceof NodeHolder && ((NodeHolder) vh).isEnabledNode()) {
                    return makeMovementFlags(ItemTouchHelper.UP | ItemTouchHelper.DOWN, 0);
                }
                return 0;
            }

            @Override
            public boolean canDropOver(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder from,
                    @NonNull RecyclerView.ViewHolder to) {
                return to instanceof NodeHolder && ((NodeHolder) to).isEnabledNode();
            }

            @Override
            public boolean onMove(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder from,
                    @NonNull RecyclerView.ViewHolder to) {
                dragging = true;
                return adapter.swapEnabled(from.getBindingAdapterPosition(), to.getBindingAdapterPosition());
            }

            @Override
            public void onSwiped(@NonNull RecyclerView.ViewHolder vh, int direction) {}

            @Override
            public void clearView(@NonNull RecyclerView rv, @NonNull RecyclerView.ViewHolder vh) {
                super.clearView(rv, vh);
                if (dragging) {
                    dragging = false;
                    adapter.commitEnabledOrder();
                }
            }
        });
        touchHelper.attachToRecyclerView(list);

        repo.exitPolicy().observe(this, p -> refresh());
        repo.status().observe(this, s -> refresh());
        repo.profiles().observe(this, ps -> refresh());
    }

    @Override
    protected void onResume() {
        super.onResume();
        refresh();
    }

    private void refresh() {
        if (dragging) return;
        ExitPolicy policy = repo.currentExitPolicy();
        boolean androidAlwaysActive = SystemVpn.blocksOtherTraffic() || SystemVpn.isAlwaysOn();

        bindingMode = true;
        int checked = policy.isAlwaysOn() ? R.id.exit_mode_always_on
                : policy.isOn() ? R.id.exit_mode_on : R.id.exit_mode_disabled;
        modeGroup.check(checked);
        bindingMode = false;

        boolean locked = androidAlwaysActive;
        btnDisabled.setEnabled(!locked);
        btnOn.setEnabled(!locked);
        btnAlwaysOn.setEnabled(!locked);
        modeGroup.setAlpha(locked ? 0.5f : 1.0f);
        alwaysOnCard.setVisibility(locked ? View.VISIBLE : View.GONE);

        int descRes = policy.isAlwaysOn() ? R.string.exit_mode_always_on_desc
                : policy.isOn() ? R.string.exit_mode_on_desc : R.string.exit_mode_disabled_desc;
        modeDesc.setText(descRes);

        adapter.rebuild(policy, repo.status().getValue(), repo.profiles().getValue());
    }

    private String profileName(String id, List<Profile> profiles) {
        if (profiles != null) {
            for (Profile p : profiles) if (p.id.equals(id)) return p.displayName();
        }
        return id;
    }

    private void onEnabledNodeClicked(ExitChoice choice, int enabledIndex) {
        List<String> actions = new ArrayList<>();
        List<Runnable> runnables = new ArrayList<>();
        if (enabledIndex > 0) {
            actions.add(getString(R.string.exit_move_to_top));
            runnables.add(() -> repo.setExitPolicy(repo.currentExitPolicy().promoteToTop(choice)));
        }
        actions.add(getString(R.string.exit_move_to_disabled));
        runnables.add(() -> repo.setExitPolicy(repo.currentExitPolicy().removeNode(choice)));

        new MaterialAlertDialogBuilder(this)
                .setTitle(choice.name)
                .setItems(actions.toArray(new CharSequence[0]), (d, which) -> runnables.get(which).run())
                .show();
    }

    private void onDisabledNodeClicked(ExitChoice choice) {
        ExitPolicy next = repo.currentExitPolicy().promoteToTop(choice);
        if (next.isDisabled() && !(SystemVpn.blocksOtherTraffic() || SystemVpn.isAlwaysOn())) {
            next = next.withMode(ExitPolicy.MODE_ON);
        }
        repo.setExitPolicy(next);
        Toast.makeText(this, getString(R.string.exit_moved_to_top, choice.name), Toast.LENGTH_SHORT).show();
    }

    private static final class Row {
        static final int HEADER = 0;
        static final int EMPTY = 1;
        static final int NODE = 2;

        final int type;
        final String text;
        final ExitChoice choice;
        final String networkName;
        final Boolean online;
        final boolean enabled;
        final boolean active;

        Row(int type, String text) {
            this.type = type;
            this.text = text;
            this.choice = null;
            this.networkName = null;
            this.online = null;
            this.enabled = false;
            this.active = false;
        }

        Row(ExitChoice choice, String networkName, Boolean online, boolean enabled, boolean active) {
            this.type = NODE;
            this.text = null;
            this.choice = choice;
            this.networkName = networkName;
            this.online = online;
            this.enabled = enabled;
            this.active = active;
        }
    }

    private final class Adapter extends RecyclerView.Adapter<RecyclerView.ViewHolder> {
        private final List<Row> rows = new ArrayList<>();

        void rebuild(ExitPolicy policy, CoreStatus status, List<Profile> profiles) {
            rows.clear();
            CoreStatus.Exit activeExit = status != null && status.exit != null && status.exit.active ? status.exit : null;

            rows.add(new Row(Row.HEADER, getString(R.string.exit_section_enabled)));
            if (policy.nodes.isEmpty()) {
                rows.add(new Row(Row.EMPTY, getString(R.string.exit_enabled_empty)));
            } else {
                for (ExitChoice c : policy.nodes) {
                    CoreStatus.ProfileStatus ps = status == null ? null : status.get(c.profile);
                    Boolean online = ps == null ? null : ps.exitOnline(c.node);
                    boolean active = activeExit != null
                            && c.profile.equals(activeExit.profile) && c.node.equals(activeExit.node);
                    rows.add(new Row(c, profileName(c.profile, profiles), online, true, active));
                }
            }

            rows.add(new Row(Row.HEADER, getString(R.string.exit_section_disabled)));
            int disabledAdded = 0;
            if (status != null && profiles != null) {
                for (Profile p : profiles) {
                    CoreStatus.ProfileStatus ps = status.get(p.id);
                    if (ps == null) continue;
                    for (CoreStatus.ExitNode x : ps.exitNodes) {
                        ExitChoice c = new ExitChoice(p.id, x.id, x.name);
                        if (policy.nodes.contains(c)) continue;
                        rows.add(new Row(c, p.displayName(), ps.exitOnline(x.id), false, false));
                        disabledAdded++;
                    }
                }
            }
            if (disabledAdded == 0) {
                rows.add(new Row(Row.EMPTY, getString(R.string.exit_disabled_empty)));
            }
            notifyDataSetChanged();
        }

        boolean swapEnabled(int from, int to) {
            if (from < 0 || to < 0 || from >= rows.size() || to >= rows.size()) return false;
            if (!rows.get(from).enabled || !rows.get(to).enabled) return false;
            Collections.swap(rows, from, to);
            notifyItemMoved(from, to);
            return true;
        }

        void commitEnabledOrder() {
            List<ExitChoice> ordered = new ArrayList<>();
            for (Row r : rows) {
                if (r.type == Row.NODE && r.enabled && r.choice != null) ordered.add(r.choice);
            }
            repo.setExitPolicy(repo.currentExitPolicy().withNodes(ordered));
        }

        int enabledIndexOf(int adapterPos) {
            int idx = 0;
            for (int i = 0; i < adapterPos && i < rows.size(); i++) {
                if (rows.get(i).type == Row.NODE && rows.get(i).enabled) idx++;
            }
            return idx;
        }

        @Override
        public int getItemViewType(int position) {
            return rows.get(position).type;
        }

        @Override
        public int getItemCount() {
            return rows.size();
        }

        @NonNull
        @Override
        public RecyclerView.ViewHolder onCreateViewHolder(@NonNull ViewGroup parent, int viewType) {
            LayoutInflater inf = LayoutInflater.from(parent.getContext());
            if (viewType == Row.HEADER) {
                TextView tv = new TextView(parent.getContext());
                tv.setLayoutParams(new RecyclerView.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
                int padTop = Math.round(16 * parent.getResources().getDisplayMetrics().density);
                int padBot = Math.round(8 * parent.getResources().getDisplayMetrics().density);
                tv.setPadding(4, padTop, 4, padBot);
                tv.setTextAppearance(com.google.android.material.R.style.TextAppearance_Material3_TitleSmall);
                return new TextHolder(tv);
            }
            if (viewType == Row.EMPTY) {
                TextView tv = new TextView(parent.getContext());
                tv.setLayoutParams(new RecyclerView.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
                int pad = Math.round(8 * parent.getResources().getDisplayMetrics().density);
                tv.setPadding(4, pad, 4, pad);
                tv.setTextAppearance(com.google.android.material.R.style.TextAppearance_Material3_BodyMedium);
                tv.setAlpha(0.7f);
                return new TextHolder(tv);
            }
            return new NodeHolder(inf.inflate(R.layout.item_exit_node, parent, false));
        }

        @Override
        public void onBindViewHolder(@NonNull RecyclerView.ViewHolder holder, int position) {
            Row r = rows.get(position);
            if (holder instanceof TextHolder) {
                ((TextHolder) holder).text.setText(r.text);
            } else if (holder instanceof NodeHolder) {
                ((NodeHolder) holder).bind(r);
            }
        }
    }

    private static final class TextHolder extends RecyclerView.ViewHolder {
        final TextView text;

        TextHolder(TextView tv) {
            super(tv);
            text = tv;
        }
    }

    private final class NodeHolder extends RecyclerView.ViewHolder {
        final TextView name, sub, badge;
        final ImageView handle;
        Row row;

        @SuppressLint("ClickableViewAccessibility")
        NodeHolder(View v) {
            super(v);
            name = v.findViewById(R.id.exit_item_name);
            sub = v.findViewById(R.id.exit_item_sub);
            badge = v.findViewById(R.id.exit_item_badge);
            handle = v.findViewById(R.id.exit_drag_handle);
            v.setOnClickListener(x -> {
                if (row == null || row.choice == null) return;
                if (row.enabled) onEnabledNodeClicked(row.choice, adapter.enabledIndexOf(getBindingAdapterPosition()));
                else onDisabledNodeClicked(row.choice);
            });
            handle.setOnTouchListener((view, event) -> {
                if (event.getActionMasked() == MotionEvent.ACTION_DOWN && row != null && row.enabled) {
                    touchHelper.startDrag(this);
                }
                return false;
            });
        }

        boolean isEnabledNode() {
            return row != null && row.enabled;
        }

        void bind(Row r) {
            row = r;
            int dotColor = Boolean.TRUE.equals(r.online) ? StatusDotSpan.COLOR_ONLINE : StatusDotSpan.COLOR_OFFLINE;
            boolean filled = r.online != null;
            int gapPx = Math.round(6 * itemView.getResources().getDisplayMetrics().density);
            name.setText(StatusDotSpan.afterLabel(r.choice.name, dotColor, filled, gapPx));

            String statusStr = r.online == null ? getString(R.string.online_unknown)
                    : getString(r.online ? R.string.online : R.string.offline);
            String hint = r.enabled
                    ? getString(R.string.exit_via, r.networkName, statusStr)
                    : getString(R.string.exit_disabled_sub, r.networkName, statusStr);
            sub.setText(hint);
            badge.setVisibility(r.active ? View.VISIBLE : View.GONE);
            handle.setVisibility(r.enabled ? View.VISIBLE : View.GONE);
        }
    }
}
