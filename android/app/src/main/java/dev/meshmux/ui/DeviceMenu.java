package dev.meshmux.ui;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.os.Build;
import android.view.View;
import android.widget.ImageView;
import android.widget.TextView;
import android.widget.Toast;

import com.google.android.material.bottomsheet.BottomSheetDialog;
import com.google.android.material.button.MaterialButton;
import com.google.android.material.dialog.MaterialAlertDialogBuilder;

import dev.meshmux.R;
import dev.meshmux.Repository;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.ExitChoice;
import dev.meshmux.model.Profile;

/** What can be done with one device: see and copy its addresses, settle a collision, use it as exit. */
final class DeviceMenu {
    private final Activity activity;
    private final Repository repo;

    DeviceMenu(Activity activity, Repository repo) {
        this.activity = activity;
        this.repo = repo;
    }

    static int onlineIcon(CoreStatus.Device d) {
        return d.online == null ? R.drawable.status_unknown
                : d.online ? R.drawable.status_online : R.drawable.status_offline;
    }

    static int onlineText(CoreStatus.Device d) {
        return d.online == null ? R.string.online_unknown : d.online ? R.string.online : R.string.offline;
    }

    void show(Profile p, CoreStatus.Device d) {
        BottomSheetDialog sheet = new BottomSheetDialog(activity);
        sheet.setContentView(R.layout.sheet_device);
        this.<TextView>find(sheet, R.id.title).setText(d.name);
        this.<TextView>find(sheet, R.id.subtitle).setText(
                activity.getString(R.string.device_subtitle, activity.getString(onlineText(d)), p.displayName()));
        this.<ImageView>find(sheet, R.id.online).setImageResource(onlineIcon(d));

        address(sheet, R.id.row_dns, R.id.dns, d.dns);
        address(sheet, R.id.row_v4, R.id.v4, d.v4);
        address(sheet, R.id.row_v6, R.id.v6, d.v6);
        address(sheet, R.id.row_qualified, R.id.qualified, d.qualified ? null : d.qualifiedName);
        address(sheet, R.id.row_qualified_v6, R.id.qualified_v6, d.qualified ? null : d.qualifiedV6);
        address(sheet, R.id.row_own, R.id.own, !d.qualified ? null : d.networkV4 != null ? d.networkV4 : d.networkV6);

        View warning = find(sheet, R.id.collision);
        warning.setVisibility(d.needsDecision() ? View.VISIBLE : View.GONE);
        warning.setOnClickListener(v -> {
            sheet.dismiss();
            showCollision(p, d);
        });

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

    private void exitButton(BottomSheetDialog sheet, Profile p, CoreStatus.Device d) {
        CoreStatus status = repo.status().getValue();
        CoreStatus.ProfileStatus ps = status == null ? null : status.get(p.id);
        if (ps == null) return;
        for (CoreStatus.ExitNode x : ps.exitNodes) {
            if (!x.devices.contains(d.id)) continue;
            ExitChoice current = repo.exitNode().getValue();
            boolean inUse = current != null && current.profile.equals(p.id) && current.node.equals(x.id);
            MaterialButton b = find(sheet, R.id.use_exit);
            b.setText(inUse ? R.string.exit_stop : R.string.exit_use);
            b.setVisibility(View.VISIBLE);
            b.setOnClickListener(v -> {
                repo.setExitNode(inUse ? null : new ExitChoice(p.id, x.id, x.name));
                sheet.dismiss();
            });
            return;
        }
    }

    /** Explains which device the shared address reaches and offers both ways out. */
    void showCollision(Profile p, CoreStatus.Device d) {
        StringBuilder text = new StringBuilder();
        for (CoreStatus.Collision c : d.collisions) {
            Profile other = repo.find(c.profile);
            CoreStatus status = repo.status().getValue();
            CoreStatus.ProfileStatus ps = status == null ? null : status.get(c.profile);
            CoreStatus.Device device = ps == null ? null : ps.device(c.device);
            String otherName = activity.getString(R.string.collision_device, device == null ? c.device : device.name,
                    other == null ? c.profile : other.displayName());
            String thisName = activity.getString(R.string.collision_device, d.name, p.displayName());
            text.append(activity.getString(c.otherWins ? R.string.collision_other_wins : R.string.collision_this_wins,
                    c.addresses.get(0), otherName, thisName)).append("\n\n");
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
