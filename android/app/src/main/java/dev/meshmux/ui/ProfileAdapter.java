package dev.meshmux.ui;

import android.content.Context;
import android.view.LayoutInflater;
import android.view.View;
import android.view.ViewGroup;
import android.widget.TextView;

import androidx.annotation.NonNull;
import androidx.recyclerview.widget.RecyclerView;

import com.google.android.material.button.MaterialButton;
import com.google.android.material.button.MaterialButtonToggleGroup;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

import dev.meshmux.R;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.Profile;

final class ProfileAdapter extends RecyclerView.Adapter<ProfileAdapter.Holder> {
    interface Callbacks {
        void onModeChanged(Profile p, String mode);

        void onMove(int from, int to);

        void onEdit(Profile p);

        void onLogin(Profile p, String url);
    }

    private final Callbacks callbacks;
    private List<Profile> profiles = new ArrayList<>();
    private CoreStatus status = CoreStatus.EMPTY;
    private Map<String, String> loginUrls = new HashMap<>();
    private final Set<String> expanded = new HashSet<>(); // profiles whose peer list is shown
    private int dragFrom = -1, dragTo = -1;

    ProfileAdapter(Callbacks callbacks) {
        this.callbacks = callbacks;
    }

    void setProfiles(List<Profile> ps) {
        if (dragFrom >= 0) return; // don't fight an ongoing drag; the commit brings a fresh list
        profiles = new ArrayList<>(ps);
        notifyDataSetChanged();
    }

    void setStatus(CoreStatus s) {
        status = s == null ? CoreStatus.EMPTY : s;
        if (dragFrom < 0) notifyItemRangeChanged(0, profiles.size());
    }

    void setLoginUrls(Map<String, String> urls) {
        loginUrls = urls;
        if (dragFrom < 0) notifyItemRangeChanged(0, profiles.size());
    }

    /** During a drag: only moves rows on screen. */
    void moveVisual(int from, int to) {
        if (from < 0 || to < 0) return;
        if (dragFrom < 0) dragFrom = from;
        dragTo = to;
        Collections.swap(profiles, from, to);
        notifyItemMoved(from, to);
    }

    /** Drag finished: persist the new order. */
    void commitDrag() {
        int from = dragFrom, to = dragTo;
        dragFrom = dragTo = -1;
        if (from >= 0 && to >= 0 && from != to) callbacks.onMove(from, to);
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
        h.bind(profiles.get(position), position);
    }

    final class Holder extends RecyclerView.ViewHolder {
        final TextView name, subtitle, statusText, peers;
        final MaterialButtonToggleGroup mode;
        final MaterialButton login, up, down;
        boolean binding;
        Profile profile;

        Holder(View v) {
            super(v);
            name = v.findViewById(R.id.name);
            subtitle = v.findViewById(R.id.subtitle);
            statusText = v.findViewById(R.id.status);
            peers = v.findViewById(R.id.peers);
            mode = v.findViewById(R.id.mode);
            login = v.findViewById(R.id.login);
            up = v.findViewById(R.id.move_up);
            down = v.findViewById(R.id.move_down);
            v.setOnClickListener(x -> callbacks.onEdit(profile));
            mode.addOnButtonCheckedListener((group, id, checked) -> {
                if (binding || !checked || profile == null) return;
                String m = id == R.id.mode_on ? Profile.MODE_ON
                        : id == R.id.mode_qualified ? Profile.MODE_QUALIFIED : Profile.MODE_OFF;
                callbacks.onModeChanged(profile, m);
            });
            up.setOnClickListener(x -> {
                int p = getBindingAdapterPosition();
                if (p > 0) callbacks.onMove(p, p - 1);
            });
            down.setOnClickListener(x -> {
                int p = getBindingAdapterPosition();
                if (p >= 0 && p < profiles.size() - 1) callbacks.onMove(p, p + 1);
            });
        }

        void bind(Profile p, int position) {
            Context c = itemView.getContext();
            profile = p;
            binding = true;
            name.setText(p.displayName());
            String kind = c.getString(p.isNetbird() ? R.string.kind_netbird : R.string.kind_tailscale);
            subtitle.setText(c.getString(R.string.profile_subtitle, kind, p.label, position + 1));
            int checked = Profile.MODE_ON.equals(p.mode) ? R.id.mode_on
                    : Profile.MODE_QUALIFIED.equals(p.mode) ? R.id.mode_qualified : R.id.mode_off;
            mode.check(checked);
            up.setEnabled(position > 0);
            down.setEnabled(position < profiles.size() - 1);

            CoreStatus.ProfileStatus s = status.get(p.id);
            boolean hasPeers = s != null && "connected".equals(s.state) && !s.peerNames.isEmpty()
                    && !Profile.MODE_OFF.equals(p.mode);
            boolean open = hasPeers && expanded.contains(p.id);
            String text = describe(c, p, s);
            statusText.setText(hasPeers ? c.getString(open ? R.string.peers_hide : R.string.peers_show, text) : text);
            statusText.setOnClickListener(!hasPeers ? null : x -> {
                if (!expanded.remove(p.id)) expanded.add(p.id);
                notifyItemChanged(getBindingAdapterPosition());
            });
            statusText.setClickable(hasPeers); // otherwise taps fall through to the card
            peers.setVisibility(open ? View.VISIBLE : View.GONE);
            peers.setText(open ? String.join("\n", s.peerNames) : "");
            String url = loginUrls.get(p.id);
            if (url == null && s != null) url = s.loginUrl;
            final String loginUrl = url;
            login.setVisibility(loginUrl != null && !Profile.MODE_OFF.equals(p.mode) ? View.VISIBLE : View.GONE);
            login.setOnClickListener(x -> callbacks.onLogin(p, loginUrl));
            binding = false;
        }
    }

    static String describe(Context c, Profile p, CoreStatus.ProfileStatus s) {
        if (Profile.MODE_OFF.equals(p.mode)) return c.getString(R.string.state_off);
        if (s == null) return c.getString(R.string.state_not_running);
        StringBuilder sb = new StringBuilder(s.state == null ? "?" : s.state.replace('_', ' '));
        if (s.address != null) sb.append(" · ").append(s.address);
        if ("connected".equals(s.state)) {
            sb.append(" · ").append(c.getResources().getQuantityString(R.plurals.peers, s.peers, s.peers));
        }
        if (s.error != null) sb.append("\n").append(s.error);
        return sb.toString();
    }
}
