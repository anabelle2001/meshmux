/*
 * Host smoke test for libmeshmux_go: starts one client per argument
 * ("tailscale" or "netbird") without credentials, prints every event and
 * exits 0 once each client has emitted a login_url (1 on timeout).
 *
 *   cc -o smoke smoke.c -I.. -L<dir> -lmeshmux_go -Wl,-rpath,<dir>
 *   ./smoke <state-root> tailscale netbird
 */
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "meshmux_go.h"

#define MAX 8
static uint64_t handles[MAX];
static atomic_int got_url[MAX];
static int n;

static void on_packet(uint64_t h, const uint8_t *p, size_t len) {
	(void)p;
	printf("[%llu] packet %zu bytes\n", (unsigned long long)h, len);
}

static void on_event(uint64_t h, const char *json) {
	printf("[%llu] event %s\n", (unsigned long long)h, json);
	fflush(stdout);
	if (strstr(json, "\"type\":\"login_url\""))
		for (int i = 0; i < n; i++)
			if (handles[i] == h)
				atomic_store(&got_url[i], 1);
}

static void die(const char *what) {
	char *e = mmgo_last_error();
	fprintf(stderr, "%s failed: %s\n", what, e ? e : "(no error)");
	mmgo_free_string(e);
	exit(1);
}

int main(int argc, char **argv) {
	if (argc < 3) {
		fprintf(stderr, "usage: %s <state-root> tailscale|netbird...\n", argv[0]);
		return 2;
	}
	mmgo_init(on_packet, on_event);

	if (mmgo_new("{\"kind\":\"bogus\",\"state_dir\":\"/tmp\"}") != 0) die("rejecting a bad kind");
	char *e = mmgo_last_error();
	printf("expected error: %s\n", e);
	mmgo_free_string(e);

	for (int i = 2; i < argc && n < MAX; i++, n++) {
		char cfg[1024];
		const char *extra = strcmp(argv[i], "netbird") == 0
			? ",\"management_url\":\"https://api.netbird.io:443\"" : "";
		snprintf(cfg, sizeof cfg,
			"{\"kind\":\"%s\",\"state_dir\":\"%s/%d-%s\",\"hostname\":\"meshmux-smoke\"%s}",
			argv[i], argv[1], n, argv[i], extra);
		handles[n] = mmgo_new(cfg);
		if (!handles[n]) die("mmgo_new");
		printf("created %s handle %llu\n", argv[i], (unsigned long long)handles[n]);
		if (mmgo_start(handles[n]) != 0) die("mmgo_start");
		/* A packet before anything is up must be dropped quietly. */
		uint8_t junk[20] = {0x45};
		mmgo_send(handles[n], junk, sizeof junk);
	}

	int done = 0;
	for (int t = 0; t < 90 && !done; t++) {
		sleep(1);
		done = 1;
		for (int i = 0; i < n; i++)
			done &= atomic_load(&got_url[i]);
	}

	for (int i = 0; i < n; i++) {
		if (mmgo_stop(handles[i]) != 0) die("mmgo_stop");
		if (mmgo_stop(handles[i]) != 0) die("second mmgo_stop");
		mmgo_free(handles[i]);
	}
	if (mmgo_start(handles[0]) == 0) die("start of a freed handle succeeding");
	printf(done ? "OK: every client produced a login URL\n" : "FAIL: timed out waiting for login URLs\n");
	return done ? 0 : 1;
}
