package dev.meshmux.ui;

import android.os.Bundle;

import androidx.activity.EdgeToEdge;
import androidx.appcompat.app.AppCompatActivity;

/** Applies the colours picked in the settings. */
abstract class BaseActivity extends AppCompatActivity {
    private int color;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        color = Look.color(this);
        Look.applyColor(this, color);
        EdgeToEdge.enable(this);
        super.onCreate(savedInstanceState);
    }

    @Override
    protected void onStart() {
        super.onStart();
        if (color != Look.color(this)) recreate(); // changed in the settings meanwhile
    }
}
