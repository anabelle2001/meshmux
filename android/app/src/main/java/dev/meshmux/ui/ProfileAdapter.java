package dev.meshmux.ui;

import android.content.Context;
import android.view.LayoutInflater;
import android.view.View;
import android.view.ViewGroup;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import androidx.annotation.NonNull;
import androidx.core.view.ViewCompat;
import androidx.recyclerview.widget.RecyclerView;

import com.google.android.material.button.MaterialButton;
import com.google.android.material.button.MaterialButtonToggleGroup;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

import dev.meshmux.R;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.Profile;

final class ProfileAdapter extends RecyclerView.Adapter<ProfileAdapter.Holder> {
    interface Callbacks {
        void onModeChanged(Profile p, String mode);

        void onEdit(Profile p);

        void onLogin(Profile p);

        void onDevice(Profile p, CoreStatus.Device d);

        void onCollision(Profile p, CoreStatus.Device d);

        /** The device list is now visible. */
        void onExpanded(Profile p);
    }

    private final Callbacks callbacks;
    private List<Profile> profiles = new ArrayList<>();
    private CoreStatus status = CoreStatus.EMPTY;
    private final Set<String> expanded = new HashSet<>(); // profiles whose peer list is shown
    private boolean enabled = true;

    ProfileAdapter(Callbacks callbacks) {
        this.callbacks = callbacks;
    }

    void setProfiles(List<Profile> ps) {
        profiles = new ArrayList<>(ps);
        notifyDataSetChanged();
    }

    /** Ids of the profiles whose devices are visible. */
    List<String> expanded() {
        List<String> out = new ArrayList<>();
        for (Profile p : profiles) if (expanded.contains(p.id) && hasDevices(p, status.get(p.id))) out.add(p.id);
        return out;
    }

    private boolean hasDevices(Profile p, CoreStatus.ProfileStatus s) {
        return enabled && s != null && s.connected() && !s.devices.isEmpty() && !Profile.MODE_OFF.equals(p.mode);
    }

    void setEnabled(boolean on) {
        enabled = on;
        notifyItemRangeChanged(0, profiles.size());
    }

    void setStatus(CoreStatus s) {
        status = s == null ? CoreStatus.EMPTY : s;
        notifyItemRangeChanged(0, profiles.size());
    }

    private String profileName(String id) {
        for (Profile p : profiles) if (p.id.equals(id)) return p.displayName();
        return id;
    }

    @Override
    public int getItemCount() {
        return profiles.size();
    }

    @NonNull
    @Override
    public Holder onCreateViewHolder(@NonNull ViewGroup parent, int viewType) {
        return new Holder(LayoutInflater.from(parent.getContext()).inflate(R.layout.item_profile, parent, false));
    }

    @Override
    public void onBindViewHolder(@NonNull Holder h, int position) {
        h.bind(profiles.get(position));
    }

    final class Holder extends RecyclerView.ViewHolder {
        final TextView name, subtitle, statusText, onBlockedNote;
        final LinearLayout devices;
        final View devicesHeader, devicesDivider;
        final TextView devicesTitle;
        final ImageView devicesArrow;
        final View gear, statusRow;
        final MaterialButtonToggleGroup mode;
        final MaterialButton modeOn, login;
        boolean binding;
        Profile profile;

        Holder(View v) {
            super(v);
            name = v.findViewById(R.id.name);
            subtitle = v.findViewById(R.id.subtitle);
            statusText = v.findViewById(R.id.status);
            onBlockedNote = v.findViewById(R.id.on_blocked_note);
            gear = v.findViewById(R.id.configure);
            statusRow = v.findViewById(R.id.status_row);
            devices = v.findViewById(R.id.devices);
            devicesHeader = v.findViewById(R.id.devices_header);
            devicesDivider = v.findViewById(R.id.devices_divider);
            devicesTitle = v.findViewById(R.id.devices_title);
            devicesArrow = v.findViewById(R.id.devices_arrow);
            mode = v.findViewById(R.id.mode);
            modeOn = v.findViewById(R.id.mode_on);
            login = v.findViewById(R.id.login);
            v.setOnClickListener(x -> callbacks.onEdit(profile));
            gear.setOnClickListener(x -> callbacks.onEdit(profile));
            mode.addOnButtonCheckedListener((group, id, checked) -> {
                if (binding || !checked || profile == null) return;
                String m = id == R.id.mode_on ? Profile.MODE_ON
                        : id == R.id.mode_qualified ? Profile.MODE_QUALIFIED : Profile.MODE_OFF;
                callbacks.onModeChanged(profile, m);
            });
        }

        void bind(Profile p) {
            Context c = itemView.getContext();
            profile = p;
            binding = true;

            CoreStatus.ProfileStatus s = status.get(p.id);
            bindTitleWithDot(c, p, s);
            String kind = c.getString(p.isNetbird() ? R.string.kind_netbird : R.string.kind_tailscale);
            subtitle.setText(c.getString(R.string.profile_subtitle, kind, p.label));

            int checked = Profile.MODE_ON.equals(p.mode) ? R.id.mode_on
                    : Profile.MODE_QUALIFIED.equals(p.mode) ? R.id.mode_qualified : R.id.mode_off;
            mode.check(checked);

            boolean onBlocked = s != null && !s.onBlockedBy.isEmpty() && !Profile.MODE_ON.equals(p.mode);
            modeOn.setEnabled(!onBlocked);
            if (onBlocked) {
                List<String> names = new ArrayList<>();
                for (CoreStatus.OnBlocker b : s.onBlockedBy) names.add(profileName(b.profile));
                onBlockedNote.setText(c.getString(R.string.on_blocked_by, String.join(", ", names)));
                onBlockedNote.setVisibility(View.VISIBLE);
            } else {
                onBlockedNote.setVisibility(View.GONE);
            }

            boolean hasPeers = hasDevices(p, s);
            boolean open = hasPeers && expanded.contains(p.id);
            String text = describe(c, p, s);
            statusText.setText(text);
            devicesHeader.setVisibility(hasPeers ? View.VISIBLE : View.GONE);
            devicesDivider.setVisibility(hasPeers ? View.VISIBLE : View.GONE);
            if (hasPeers) {
                int online = 0;
                for (CoreStatus.Device d : s.devices) if (Boolean.TRUE.equals(d.online)) online++;
                devicesTitle.setText(c.getResources().getQuantityString(R.plurals.devices, s.devices.size(), s.devices.size(), online));
                devicesArrow.setImageResource(open ? R.drawable.ic_arrow_up : R.drawable.ic_arrow_down);
                ViewCompat.setStateDescription(devicesHeader, c.getString(open ? R.string.devices_hide : R.string.devices_show));
                devicesHeader.setOnClickListener(x -> {
                    if (!expanded.remove(p.id)) {
                        expanded.add(p.id);
                        callbacks.onExpanded(p);
                    }
                    notifyItemChanged(getBindingAdapterPosition());
                });
            }
            devices.setVisibility(open ? View.VISIBLE : View.GONE);
            bindDevices(p, open ? s.devices : Collections.emptyList());
            boolean needsLogin = enabled && s != null && s.needsLogin() && !Profile.MODE_OFF.equals(p.mode);
            login.setVisibility(needsLogin ? View.VISIBLE : View.GONE);
            statusRow.setVisibility(needsLogin || !text.isEmpty() ? View.VISIBLE : View.GONE);
            login.setOnClickListener(x -> callbacks.onLogin(p));
            binding = false;
        }

        /** Green: connected. Red: needs the user. Gray: off, or still on its way. */
        void bindTitleWithDot(Context c, Profile p, CoreStatus.ProfileStatus s) {
            boolean off = !enabled || s == null || Profile.MODE_OFF.equals(p.mode);
            boolean green = !off && s.connected(), red = !off && s.failed();
            int color = green ? StatusDotSpan.COLOR_ONLINE
                    : red ? StatusDotSpan.COLOR_FAILED : StatusDotSpan.COLOR_OFFLINE;
            int gapPx = Math.round(6 * c.getResources().getDisplayMetrics().density);
            name.setText(StatusDotSpan.afterLabel(p.displayName(), color, true, gapPx));
            String stateDesc = c.getString(green ? R.string.state_connected : red ? R.string.state_failed
                    : off ? R.string.state_off : R.string.state_connecting);
            name.setContentDescription(p.displayName() + ", " + stateDesc);
        }

        /** Reuses the rows from last time; the list is rebound on every status change. */
        void bindDevices(Profile p, List<CoreStatus.Device> list) {
            int gapPx = Math.round(8 * devices.getResources().getDisplayMetrics().density);
            while (devices.getChildCount() > list.size()) devices.removeViewAt(devices.getChildCount() - 1);
            for (int i = 0; i < list.size(); i++) {
                View row = devices.getChildAt(i);
                if (row == null) {
                    row = LayoutInflater.from(devices.getContext()).inflate(R.layout.item_device, devices, false);
                    row.setTag(new DeviceRow(row));
                    devices.addView(row);
                }
                CoreStatus.Device d = list.get(i);
                DeviceRow r = (DeviceRow) row.getTag();
                String label = d.dns == null ? d.name : d.dns;
                r.name.setText(StatusDotSpan.beforeLabel(label, DeviceMenu.onlineColor(d), DeviceMenu.onlineFilled(d), gapPx));
                r.name.setContentDescription(label + ", " + devices.getContext().getString(DeviceMenu.onlineText(d)));
                r.latency.setText(DeviceMenu.latency(devices.getContext(), d));
                r.collision.setVisibility(d.needsDecision() ? View.VISIBLE : View.GONE);
                r.collision.setOnClickListener(x -> callbacks.onCollision(p, d));
                row.setOnClickListener(x -> callbacks.onDevice(p, d));
            }
        }
    }

    private static final class DeviceRow {
        final TextView name, latency;
        final View collision;

        DeviceRow(View v) {
            name = v.findViewById(R.id.device_name);
            latency = v.findViewById(R.id.latency);
            collision = v.findViewById(R.id.collision);
        }
    }

    /** What the dot can't say; empty if it says it all. */
    private String describe(Context c, Profile p, CoreStatus.ProfileStatus s) {
        if (!enabled || Profile.MODE_OFF.equals(p.mode)) return "";
        if (s == null) return c.getString(R.string.state_not_running);
        List<String> lines = new ArrayList<>();
        if (s.needsLogin()) lines.add(c.getString(R.string.state_needs_login));
        else if (s.needsApproval()) lines.add(c.getString(R.string.state_needs_approval));
        else if (!s.connected() && s.error == null) lines.add(c.getString(R.string.state_connecting));
        if (s.loginCode != null) lines.add(c.getString(R.string.login_code, s.loginCode));
        if (s.error != null) lines.add(s.error);
        return String.join("\n", lines);
    }
}
