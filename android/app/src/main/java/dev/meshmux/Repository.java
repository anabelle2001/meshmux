package dev.meshmux;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import androidx.lifecycle.LiveData;
import androidx.lifecycle.MutableLiveData;

import java.io.File;
import java.io.IOException;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import org.json.JSONException;
import org.json.JSONObject;

import dev.meshmux.core.CoreSession;
import dev.meshmux.model.CoreStatus;
import dev.meshmux.model.ExitChoice;
import dev.meshmux.model.ExitPolicy;
import dev.meshmux.model.Profile;
import dev.meshmux.model.ProfileStore;

/**
 * Process-wide link between the UI and the VPN service: owns the profile store, and while the
 * service runs, a reference to its {@link CoreSession}. Native calls made on behalf of the UI run
 * on one background thread so they never block the main thread and stay in order.
 */
public final class Repository {
    private static final String TAG = "meshmux";
    public static final int MTU = 1280;

    private static Repository instance;

    public static synchronized Repository get(Context context) {
        if (instance == null) instance = new Repository(context.getApplicationContext());
        return instance;
    }

    private final Context app;
    private final ProfileStore store; // guarded by this
    private final ExecutorService coreThread = Executors.newSingleThreadExecutor(r -> new Thread(r, "meshmux-core"));
    private final Handler main = new Handler(Looper.getMainLooper());
    private volatile CoreSession session;
    private volatile boolean serviceRunning;

    private final MutableLiveData<List<Profile>> profiles = new MutableLiveData<>();
    private final MutableLiveData<CoreStatus> status = new MutableLiveData<>(CoreStatus.EMPTY);
    private final MutableLiveData<LoginPage> loginPage = new MutableLiveData<>();
    private final MutableLiveData<Boolean> enabled = new MutableLiveData<>();
    private final MutableLiveData<ExitChoice> exitNode = new MutableLiveData<>();
    private final MutableLiveData<ExitPolicy> exitPolicy = new MutableLiveData<>(ExitPolicy.DISABLED);
    private String lastStatus; // core thread only
    private final MutableLiveData<String> error = new MutableLiveData<>(null);

    private Repository(Context app) {
        this.app = app;
        try {
            store = new ProfileStore(new File(app.getFilesDir(), "meshmux.json"), new SecureRandom());
        } catch (IOException e) {
            // Deliberately fatal: silently starting over would lose the ULA prefix and slots.
            throw new IllegalStateException("cannot load profiles", e);
        }
        profiles.setValue(snapshot());
        enabled.setValue(store.enabled());
        exitNode.setValue(store.exitNode());
        exitPolicy.setValue(store.exitPolicy());
    }

    // ---- profiles ----

    public LiveData<List<Profile>> profiles() {
        return profiles;
    }

    public synchronized List<Profile> snapshot() {
        List<Profile> out = new ArrayList<>();
        for (Profile p : store.profiles()) out.add(p.copy());
        return out;
    }

    public synchronized Profile find(String id) {
        Profile p = store.find(id);
        return p == null ? null : p.copy();
    }

    public synchronized Profile newProfile(String kind) {
        return store.newProfile(kind);
    }

    public synchronized boolean labelTaken(String kind, String label, String exceptId) {
        return store.labelTaken(kind, label, exceptId);
    }

    public synchronized boolean anyActive() {
        return store.anyActive();
    }

    public synchronized String ulaPrefix() {
        return store.ulaPrefix();
    }

    /** Adds or replaces a profile, saves, and pushes the list to the core. */
    public void save(Profile p) {
        synchronized (this) {
            if (store.find(p.id) == null) store.add(p.copy());
            else store.update(p.copy());
        }
        changed();
    }

    public void setMode(String id, String mode) {
        synchronized (this) {
            Profile p = store.find(id);
            if (p == null || p.mode.equals(mode)) return;
            p.mode = mode;
        }
        changed();
    }

    /** The main switch. */
    public LiveData<Boolean> enabled() {
        return enabled;
    }

    public void setEnabled(boolean on) {
        synchronized (this) {
            if (store.enabled() == on) return;
            store.setEnabled(on);
        }
        changed();
    }

    /** The chosen exit node, or null. */
    public LiveData<ExitChoice> exitNode() {
        return exitNode;
    }

    /** Ordered exit-node policy (Disabled / On / Always On). */
    public LiveData<ExitPolicy> exitPolicy() {
        return exitPolicy;
    }

    public synchronized ExitPolicy currentExitPolicy() {
        return store.exitPolicy();
    }

    public void setExitPolicy(ExitPolicy policy) {
        synchronized (this) {
            store.setExitPolicy(policy);
        }
        changed();
    }

    public void setExitNode(ExitChoice choice) {
        synchronized (this) {
            store.setExitNode(choice);
        }
        changed();
    }

    /** Decides about one device's address collision; null undoes the decision. */
    public void setOverride(String id, String device, String decision) {
        synchronized (this) {
            Profile p = store.find(id);
            if (p == null) return;
            if (decision == null) p.overrides.remove(device);
            else p.overrides.put(device, decision);
        }
        changed();
    }

    public void move(int from, int to) {
        synchronized (this) {
            int n = store.profiles().size();
            if (from < 0 || to < 0 || from >= n || to >= n) return;
            store.move(from, to);
        }
        changed();
    }

    /** Logs the profile out (if the core runs), removes it and deletes its backend state. */
    public void delete(String id) {
        synchronized (this) {
            if (!store.remove(id)) return;
        }
        coreThread.execute(() -> {
            CoreSession s = session;
            if (s == null || !s.forget(id)) deleteRecursively(new File(stateDir(), id));
        });
        changed();
    }

    /** Logs the profile out but keeps it. The core asks for a new login unless the profile is off. */
    public void signOut(String id) {
        synchronized (this) {
            Profile p = store.find(id);
            if (p == null) return;
            p.account = null;
            p.sso = null;
        }
        changed(); // the core needs to know the current settings first
        coreThread.execute(() -> {
            CoreSession s = session;
            if (s == null || !s.signOut(id)) deleteRecursively(new File(stateDir(), id));
            refreshStatusNow();
        });
    }

    private void changed() {
        synchronized (this) {
            try {
                store.save();
            } catch (IOException e) {
                Log.e(TAG, "save", e);
                error.postValue("Couldn't save profiles: " + e.getMessage());
            }
        }
        synchronized (this) {
            enabled.postValue(store.enabled());
            exitNode.postValue(store.exitNode());
            exitPolicy.postValue(store.exitPolicy());
        }
        profiles.postValue(snapshot());
        pushProfiles();
    }

    // ---- core session (owned by the service) ----

    public File stateDir() {
        return new File(app.getFilesDir(), "profiles");
    }

    /** The MeshMux.create config (docs/jni.md). */
    public String coreConfigJson() {
        try {
            JSONObject o = new JSONObject();
            o.put("ula_prefix", ulaPrefix());
            o.put("mtu", MTU);
            o.put("state_dir", stateDir().getAbsolutePath());
            return o.toString();
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }

    public void attachSession(CoreSession s) {
        session = s;
        pushProfiles();
        refreshStatus();
    }

    public void detachSession() {
        session = null;
        refreshStatus();
    }

    public CoreSession session() {
        return session;
    }

    public void setServiceRunning(boolean running) {
        serviceRunning = running;
    }

    public boolean isServiceRunning() {
        return serviceRunning;
    }

    private void pushProfiles() {
        coreThread.execute(() -> {
            CoreSession s = session;
            if (s == null) return;
            String json;
            ExitPolicy policy;
            synchronized (Repository.this) {
                json = store.toCoreJson();
                policy = store.exitPolicy();
            }
            try {
                // First, so that internet traffic is held back from the start.
                s.setExitPolicy(policy.toCoreJson().toString());
                s.setProfiles(json);
                error.postValue(null);
            } catch (IllegalArgumentException | JSONException e) {
                error.postValue("The core rejected the profile list: " + e.getMessage());
            } catch (RuntimeException e) {
                Log.e(TAG, "setProfiles", e);
                error.postValue("setProfiles failed: " + e);
            }
            refreshStatusNow();
        });
    }

    // ---- status ----

    public LiveData<CoreStatus> status() {
        return status;
    }

    public void refreshStatus() {
        coreThread.execute(this::refreshStatusNow);
    }

    private void refreshStatusNow() {
        CoreSession s = session;
        if (s == null) {
            lastStatus = null;
            status.postValue(CoreStatus.EMPTY);
            return;
        }
        try {
            String json = s.status();
            if (json != null && json.equals(lastStatus)) return; // polled often, rarely different
            lastStatus = json;
            CoreStatus parsed = json == null ? CoreStatus.EMPTY : CoreStatus.parse(json);
            rememberAccounts(parsed);
            status.postValue(parsed);
        } catch (JSONException | RuntimeException e) {
            Log.w(TAG, "status", e);
        }
    }

    /** Keeps who each network is signed in as, so it can be shown while it's off. */
    private void rememberAccounts(CoreStatus s) {
        synchronized (this) {
            boolean changed = false;
            for (Profile p : store.profiles()) {
                CoreStatus.ProfileStatus st = s.get(p.id);
                if (st == null || st.account == null || !st.connected()) continue;
                if (Objects.equals(p.account, st.account.name) && Objects.equals(p.sso, st.account.sso)) continue;
                p.account = st.account.name;
                p.sso = st.account.sso;
                changed = true;
            }
            if (!changed) return;
            try {
                store.save();
            } catch (IOException e) {
                Log.e(TAG, "save", e);
            }
        }
        profiles.postValue(snapshot());
    }

    /** Asks for fresh {@code latencyMs} values for these profiles' devices. */
    public void measureLatency(Collection<String> ids) {
        if (ids.isEmpty()) return;
        List<String> copy = new ArrayList<>(ids);
        coreThread.execute(() -> {
            CoreSession s = session;
            if (s != null) for (String id : copy) s.measureLatency(id);
        });
    }

    // ---- errors and login URLs ----

    public LiveData<String> error() {
        return error;
    }

    public void postError(String message) {
        error.postValue(message);
    }

    /** A login page the user asked for with {@link #login}. Handled once, by whoever opens it. */
    public static final class LoginPage {
        public final String profile, url, code;
        private boolean taken;

        LoginPage(String profile, String url, String code) {
            this.profile = profile;
            this.url = url;
            this.code = code;
        }

        /** True the first time only. Main thread. */
        public boolean take() {
            boolean first = !taken;
            taken = true;
            return first;
        }
    }

    public LiveData<LoginPage> loginPage() {
        return loginPage;
    }

    public void postLoginPage(String profile, String url, String code) {
        loginPage.postValue(new LoginPage(profile, url, code));
    }

    /** Gets a login page that is still good; it arrives in {@link #loginPage}. */
    public void login(String id) {
        coreThread.execute(() -> {
            CoreSession s = session;
            if (s == null) return;
            try {
                s.login(id);
            } catch (RuntimeException e) {
                error.postValue("Couldn't log in: " + e.getMessage());
            }
            refreshStatusNow();
        });
    }

    private static void deleteRecursively(File f) {
        File[] children = f.listFiles();
        if (children != null) for (File c : children) deleteRecursively(c);
        //noinspection ResultOfMethodCallIgnored
        f.delete();
    }
}
