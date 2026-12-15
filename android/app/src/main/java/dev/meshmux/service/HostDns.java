package dev.meshmux.service;

import android.net.ConnectivityManager;
import android.net.DnsResolver;
import android.net.Network;
import android.os.Build;
import android.util.Log;

import androidx.annotation.NonNull;
import androidx.annotation.RequiresApi;

import java.util.concurrent.Executor;

/**
 * Answers DNS queries with Android's resolver, on the network below the VPN. A socket of our own
 * to the network's DNS server mostly works too, but depends on what the system and the network
 * allow apps to do; this is the path every app's lookups take without a VPN.
 */
final class HostDns {
    interface Callback {
        /** @param reply null if there is no answer */
        void onAnswer(byte[] reply);
    }

    private HostDns() {}

    static boolean supported() {
        return Build.VERSION.SDK_INT >= 29;
    }

    /** The callback runs on some other thread, or right here if the query can't be sent. */
    @RequiresApi(29)
    static void resolve(ConnectivityManager cm, byte[] query, Callback callback) {
        Network network = cm.getActiveNetwork(); // we're excluded from our own VPN
        Executor direct = Runnable::run;
        try {
            DnsResolver.getInstance().rawQuery(network, query, DnsResolver.FLAG_EMPTY, direct, null,
                    new DnsResolver.Callback<byte[]>() {
                        @Override
                        public void onAnswer(@NonNull byte[] answer, int rcode) {
                            callback.onAnswer(answer); // includes "no such name"
                        }

                        @Override
                        public void onError(@NonNull DnsResolver.DnsException error) {
                            Log.d("meshmux", "system resolver", error);
                            callback.onAnswer(null);
                        }
                    });
        } catch (RuntimeException e) {
            Log.w("meshmux", "system resolver", e);
            callback.onAnswer(null);
        }
    }

    static byte[] fromHex(String hex) {
        byte[] out = new byte[hex.length() / 2];
        for (int i = 0; i < out.length; i++) out[i] = (byte) Integer.parseInt(hex.substring(2 * i, 2 * i + 2), 16);
        return out;
    }
}
