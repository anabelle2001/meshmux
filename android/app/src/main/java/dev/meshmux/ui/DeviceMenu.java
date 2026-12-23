package dev.meshmux.ui;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.os.Build;
import android.view.View;
import android.widget.TextView;
import android.widget.Toast;

import com.google.android.material.bottomsheet.BottomSheetDialog;
import com.google.android.material.button.MaterialButton;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;

import java.util.Locale;

import dev.meshmux.R;
import dev.meshmux.Repository;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.ExitChoice;
import dev.meshmux.model.ExitPolicy;
import dev.meshmux.model.Profile;

/** What can be done with one device: inspect connection/crypto, copy addresses, settle a collision, use as exit. */
final class DeviceMenu {
    private final Activity activity;
    private final Repository repo;

    DeviceMenu(Activity activity, Repository repo) {
        this.activity = activity;
        this.repo = repo;
    }

    static int onlineColor(CoreStatus.Device d) {
        return Boolean.TRUE.equals(d.online) ? StatusDotSpan.COLOR_ONLINE : StatusDotSpan.COLOR_OFFLINE;
    }

    static boolean onlineFilled(CoreStatus.Device d) {
        return d.online != null;
    }

    static int onlineText(CoreStatus.Device d) {
        return d.online == null ? R.string.online_unknown : d.online ? R.string.online : R.string.offline;
    }

    /** Empty if not measured. */
    static String latency(Context c, CoreStatus.Device d) {
        if (d.latencyMs == null) return "";
        return d.latencyMs < 1 ? c.getString(R.string.latency_below_1)
                : c.getString(R.string.latency, Math.round(d.latencyMs));
    }

    void show(Profile p, CoreStatus.Device d) {
        BottomSheetDialog sheet = new BottomSheetDialog(activity);
        sheet.setContentView(R.layout.sheet_device);
        int gapPx = Math.round(6 * activity.getResources().getDisplayMetrics().density);
        this.<TextView>find(sheet, R.id.title).setText(
                StatusDotSpan.afterLabel(d.name, onlineColor(d), onlineFilled(d), gapPx));
        String subtitle = activity.getString(R.string.device_subtitle, activity.getString(onlineText(d)), p.displayName());
        if (d.latencyMs != null) subtitle = activity.getString(R.string.device_subtitle, subtitle, latency(activity, d));
        this.<TextView>find(sheet, R.id.subtitle).setText(subtitle);

        TextView connSummary = find(sheet, R.id.connection_summary);
        connSummary.setText(connectionSummary(d));
        View connRow = find(sheet, R.id.row_connection);
        connRow.setOnClickListener(v -> showConnectionInfo(d));

        address(sheet, R.id.row_dns, R.id.dns, d.dns);
        address(sheet, R.id.row_v4, R.id.v4, d.v4);
        address(sheet, R.id.row_v6, R.id.v6, d.v6);
        address(sheet, R.id.row_qualified, R.id.qualified, d.qualified ? null : d.qualifiedName);
        address(sheet, R.id.row_qualified_v6, R.id.qualified_v6, d.qualified ? null : d.qualifiedV6);
        address(sheet, R.id.row_own, R.id.own, !d.qualified ? null : d.networkV4 != null ? d.networkV4 : d.networkV6);

        warning(sheet, R.id.v4_collision, p, d, d.v4);
        warning(sheet, R.id.v6_collision, p, d, d.v6);

        if (d.override != null && Profile.MODE_ON.equals(p.mode)) {
            TextView decision = find(sheet, R.id.decision);
            decision.setText(Profile.QUALIFIED_DEVICE.equals(d.override) ? R.string.decided_qualified : R.string.decided_ignore);
            decision.setVisibility(View.VISIBLE);
            View undo = find(sheet, R.id.undo);
            undo.setVisibility(View.VISIBLE);
            undo.setOnClickListener(v -> {
                repo.setOverride(p.id, d.id, null);
                sheet.dismiss();
            });
        }
        exitButton(sheet, p, d);
        sheet.show();
    }

    private String connectionSummary(CoreStatus.Device d) {
        if (d.connection != null && d.connection.natTraversal != null) {
            return d.connection.natTraversal;
        }
        if (d.relayed != null) {
            return activity.getString(d.relayed ? R.string.relayed : R.string.direct);
        }
        return activity.getString(R.string.connection_idle);
    }

    private void showConnectionInfo(CoreStatus.Device d) {
        CoreStatus.ConnectionInfo c = d.connection;
        StringBuilder sb = new StringBuilder();
        if (c == null) {
            sb.append(connectionSummary(d));
            if (d.relayed != null) {
                sb.append("\n\n").append(activity.getString(R.string.connection_crypto))
                        .append(": WireGuard Noise_IKpsk2 (Curve25519, ChaCha20-Poly1305, BLAKE2s)");
            }
        } else {
            appendField(sb, R.string.connection_path, c.natTraversal);
            appendField(sb, R.string.connection_crypto, c.crypto);
            if (c.postQuantum != null) {
                appendField(sb, R.string.connection_pq,
                        activity.getString(c.postQuantum ? R.string.connection_pq_on : R.string.connection_pq_off));
            }
            if (c.localIceType != null || c.remoteIceType != null) {
                String ice = (c.localIceType != null ? c.localIceType : "?")
                        + " \u2194 "
                        + (c.remoteIceType != null ? c.remoteIceType : "?");
                appendField(sb, R.string.connection_ice, ice);
            }
            appendField(sb, R.string.connection_remote_ep, c.remoteEndpoint);
            appendField(sb, R.string.connection_local_ep, c.localEndpoint);
            appendField(sb, R.string.connection_relay, c.relay);
            if (c.lastHandshake != null && c.lastHandshake > 0) {
                appendField(sb, R.string.connection_handshake, formatAge(c.lastHandshake));
            }
            if (c.rxBytes != null || c.txBytes != null) {
                String traffic = "RX " + formatBytes(c.rxBytes == null ? 0 : c.rxBytes)
                        + "  \u00B7  TX " + formatBytes(c.txBytes == null ? 0 : c.txBytes);
                appendField(sb, R.string.connection_traffic, traffic);
            }
        }
        new MaterialAlertDialogBuilder(activity)
                .setTitle(R.string.connection_info_title)
                .setMessage(sb.toString().trim())
                .setPositiveButton(android.R.string.ok, null)
                .show();
    }

    private void appendField(StringBuilder sb, int labelRes, String value) {
        if (value == null || value.isEmpty()) return;
        if (sb.length() > 0) sb.append("\n\n");
        sb.append(activity.getString(labelRes)).append('\n').append(value);
    }

    private static String formatAge(long unixSec) {
        long now = System.currentTimeMillis() / 1000L;
        long diff = Math.max(0L, now - unixSec);
        if (diff < 60) return diff + "s ago";
        if (diff < 3600) return (diff / 60) + "m " + (diff % 60) + "s ago";
        return (diff / 3600) + "h " + ((diff % 3600) / 60) + "m ago";
    }

    private static String formatBytes(long bytes) {
        String[] units = {"B", "KiB", "MiB", "GiB", "TiB"};
        double val = Math.max(0, bytes);
        int idx = 0;
        while (val >= 1024.0 && idx + 1 < units.length) {
            val /= 1024.0;
            idx++;
        }
        return idx == 0 ? bytes + " B" : String.format(Locale.US, "%.1f %s", val, units[idx]);
    }

    private void exitButton(BottomSheetDialog sheet, Profile p, CoreStatus.Device d) {
        CoreStatus status = repo.status().getValue();
        CoreStatus.ProfileStatus ps = status == null ? null : status.get(p.id);
        if (ps == null) return;
        for (CoreStatus.ExitNode x : ps.exitNodes) {
            if (!x.devices.contains(d.id)) continue;
            ExitChoice target = new ExitChoice(p.id, x.id, x.name);
            ExitPolicy policy = repo.currentExitPolicy();
            boolean inEnabled = policy.nodes.contains(target);
            MaterialButton b = find(sheet, R.id.use_exit);
            b.setText(inEnabled ? R.string.exit_stop : R.string.exit_use);
            b.setVisibility(View.VISIBLE);
            b.setOnClickListener(v -> {
                ExitPolicy next;
                if (inEnabled) {
                    next = policy.removeNode(target);
                } else {
                    next = policy.promoteToTop(target);
                    if (next.isDisabled()) next = next.withMode(ExitPolicy.MODE_ON);
                }
                repo.setExitPolicy(next);
                sheet.dismiss();
            });
            return;
        }
    }

    private void warning(BottomSheetDialog sheet, int id, Profile p, CoreStatus.Device d, String address) {
        View v = find(sheet, id);
        v.setVisibility(address != null && d.needsDecision(address) ? View.VISIBLE : View.GONE);
        v.setOnClickListener(x -> {
            sheet.dismiss();
            showCollision(p, d, address);
        });
    }

    /**
     * Explains which device a shared address reaches and offers both ways out.
     *
     * @param only the address asked about, or null for all of them
     */
    void showCollision(Profile p, CoreStatus.Device d, String only) {
        StringBuilder text = new StringBuilder();
        for (CoreStatus.Collision c : d.collisions) {
            if (only != null && !c.addresses.contains(only)) continue;
            Profile other = repo.find(c.profile);
            CoreStatus status = repo.status().getValue();
            CoreStatus.ProfileStatus ps = status == null ? null : status.get(c.profile);
            CoreStatus.Device device = ps == null ? null : ps.device(c.device);
            String otherName = activity.getString(R.string.collision_device, device == null ? c.device : device.name,
                    other == null ? c.profile : other.displayName());
            String thisName = activity.getString(R.string.collision_device, d.name, p.displayName());
            text.append(activity.getString(c.otherWins ? R.string.collision_other_wins : R.string.collision_this_wins,
                    only != null ? only : String.join(", ", c.addresses), otherName, thisName)).append("\n\n");
        }
        text.append(activity.getString(R.string.collision_choices, d.name, d.qualifiedName));
        new MaterialAlertDialogBuilder(activity)
                .setTitle(R.string.collision_title)
                .setIcon(R.drawable.ic_warning)
                .setMessage(text)
                .setPositiveButton(R.string.use_qualified,
                        (x, w) -> repo.setOverride(p.id, d.id, Profile.QUALIFIED_DEVICE))
                .setNegativeButton(R.string.ignore, (x, w) -> repo.setOverride(p.id, d.id, Profile.IGNORE_DEVICE))
                .show();
    }

    private void address(BottomSheetDialog sheet, int rowId, int valueId, String value) {
        View row = find(sheet, rowId);
        if (value == null) {
            row.setVisibility(View.GONE);
            return;
        }
        this.<TextView>find(sheet, valueId).setText(value);
        row.setOnClickListener(v -> {
            activity.getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText(value, value));
            // Android 13 shows its own confirmation.
            if (Build.VERSION.SDK_INT < 33) Toast.makeText(activity, R.string.copied, Toast.LENGTH_SHORT).show();
        });
    }

    private <T extends View> T find(BottomSheetDialog sheet, int id) {
        T v = sheet.findViewById(id);
        if (v == null) throw new IllegalStateException("missing view");
        return v;
    }
}
