// Only for the pinned upstream Nix 2.35.6 on Linux. This translation unit
// needs -fno-access-control for the two pre-fork resource resets.
#include <nix_api_expr_internal.h>
#include <nix_api_expr.h>
#include <nix_api_flake.h>
#include <nix_api_fetchers.h>
#include <nix_api_store.h>
#include <nix_api_util.h>
#include <nix/store/remote-store-connection.hh>
#include <gc/gc.h>
#include <filesystem>
#include <unistd.h>

namespace {
nix_c_context *ctx;
EvalState *state;
nix_value *checks;
std::string result;
std::vector<int> detached;

template<typename T> T checked(T value) {
    if (nix_err_code(ctx))
        throw std::runtime_error(nix_err_msg(nullptr, ctx, nullptr));
    return value;
}

bool has(nix_value *set, const char *name) {
    if (checked(nix_get_type(ctx, set)) != NIX_TYPE_ATTRS)
        throw std::runtime_error("expected attribute set");
    return checked(nix_has_attr_byname(ctx, set, state, name));
}

nix_value *attr(nix_value *set, const char *name) {
    checked(nix_value_force(ctx, state, set));
    if (checked(nix_get_type(ctx, set)) != NIX_TYPE_ATTRS)
        throw std::runtime_error("expected attribute set");
    return checked(nix_get_attr_byname(ctx, set, state, name));
}

void quiesce() {
    namespace fs = std::filesystem;
    if (std::distance(fs::directory_iterator("/proc/self/task"), fs::directory_iterator{}) != 1)
        throw std::runtime_error("background threads after load");
    auto &eval = state->state;
    eval.fetchSettings._cache.lock()->reset();
    auto &remote = dynamic_cast<nix::RemoteStore &>(*eval.store);
    // Keep the daemon's temporary roots alive in the parent. No child may
    // reuse a pooled stream. Children exit without running Nix destructors.
    static auto idle = remote.connections->clear();
    if (remote.connections->count() || eval.store.get_ptr() != eval.buildStore.get_ptr())
        throw std::runtime_error("unexpected active store");
    for (auto &conn : idle)
        detached.push_back(conn->from.fd);
    for (auto &entry : fs::directory_iterator("/proc/self/fd")) {
        int fd = std::stoi(entry.path().filename());
        if (fd <= 2 || std::find(detached.begin(), detached.end(), fd) != detached.end())
            continue;
        if (!fs::is_directory(entry))
            throw std::runtime_error("unexpected open file or socket after load");
    }
}
}

// One load per process. Error and result strings are borrowed until the next call.
extern "C" const char *load_checks(const char *path, const char *system) try {
    setenv("GC_MARKERS", "1", 1);
    nix::Counter::enabled = true;
    GC_set_handle_fork(1);
    ctx = nix_c_context_create();
    checked(nix_libexpr_init(ctx));
    checked(nix_setting_set(ctx, "experimental-features", "nix-command flakes"));
    auto store = checked(nix_store_open(ctx, "daemon", nullptr));
    auto builder = checked(nix_eval_state_builder_new(ctx, store));
    auto fs = checked(nix_flake_settings_new(ctx));
    auto fetch = checked(nix_fetchers_settings_new(ctx));
    checked(nix_eval_state_builder_load(ctx, builder));
    builder->settings.pureEval = true;
    checked(nix_flake_settings_add_to_eval_state_builder(ctx, fs, builder));
    state = checked(nix_eval_state_build(ctx, builder));
    auto parse = checked(nix_flake_reference_parse_flags_new(ctx, fs));
    nix_flake_reference *ref;
    checked(nix_flake_reference_and_fragment_from_string(
        ctx, fetch, fs, parse, path, strlen(path), &ref, [](auto, auto, auto){}, nullptr));
    auto flags = checked(nix_flake_lock_flags_new(ctx, fs));
    checked(nix_flake_lock_flags_set_mode_check(ctx, flags));
    auto locked = checked(nix_flake_lock(ctx, fetch, fs, state, flags, ref));
    auto outputs = checked(nix_locked_flake_get_output_attrs(ctx, fs, state, locked));
    // Match the CLI lookup prefixes before fixing the shared baseline.
    checked(nix_value_force(ctx, state, outputs));
    for (auto prefix : {"packages", "legacyPackages"}) {
        if (!has(outputs, prefix)) continue;
        auto systems = attr(outputs, prefix);
        if (!has(systems, system)) continue;
        auto packages = attr(systems, system);
        if (has(packages, "checks"))
            throw std::runtime_error("ambiguous checks lookup");
    }
    checks = attr(attr(outputs, "checks"), system);
    quiesce();
    return nullptr;
} catch (const std::exception &e) {
    result = e.what();
    return result.c_str();
}

extern "C" const char *snapshot(const char *path) try {
    if (setenv("NIX_SHOW_STATS_PATH", path, 1))
        throw std::runtime_error("cannot set stats path");
    state->state.printStatistics();
    return nullptr;
} catch (const std::exception &e) {
    result = e.what();
    return result.c_str();
}

extern "C" const char *evaluate(const char *name, const char **out) try {
    for (int fd : detached)
        if (close(fd)) throw std::runtime_error("cannot detach daemon socket");
    auto drv = attr(attr(checks, name), "drvPath");
    if (checked(nix_get_type(ctx, drv)) != NIX_TYPE_STRING)
        throw std::runtime_error("expected string drvPath");
    checked(nix_get_string(ctx, drv, [](const char *p, unsigned n, void *) {
        result.assign(p, n);
    }, nullptr));
    *out = result.c_str();
    return nullptr;
} catch (const std::exception &e) {
    result = e.what();
    return result.c_str();
}
