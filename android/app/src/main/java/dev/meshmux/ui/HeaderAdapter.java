package dev.meshmux.ui;

import android.view.View;
import android.view.ViewGroup;

import androidx.annotation.NonNull;
import androidx.recyclerview.widget.RecyclerView;

/** One fixed view that scrolls with a list. */
final class HeaderAdapter extends RecyclerView.Adapter<HeaderAdapter.Holder> {
    private final View view;

    HeaderAdapter(View view) {
        this.view = view;
    }

    @NonNull
    @Override
    public Holder onCreateViewHolder(@NonNull ViewGroup parent, int viewType) {
        Holder h = new Holder(view);
        h.setIsRecyclable(false); // there is only this one view
        return h;
    }

    @Override
    public void onBindViewHolder(@NonNull Holder h, int position) {
    }

    @Override
    public int getItemCount() {
        return 1;
    }

    static final class Holder extends RecyclerView.ViewHolder {
        Holder(View v) {
            super(v);
        }
    }
}
