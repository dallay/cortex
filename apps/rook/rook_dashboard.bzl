load("@aspect_rules_js//js:defs.bzl", "js_binary", "js_run_binary", "js_test")
load("@npm//:defs.bzl", "npm_link_all_packages")


def rook_dashboard():
    # Link all npm packages from pnpm-lock.yaml so they are available as Bazel targets.
    npm_link_all_packages(name = "node_modules")

    # Source files for the dashboard
    _DASHBOARD_SRCS = native.glob(
        [
            "resources/js/**/*.ts",
            "resources/js/**/*.tsx",
            "resources/js/**/*.vue",
            "resources/js/**/*.css",
            "resources/js/**/*.json",
        ],
        allow_empty = True,
    )

    # Configuration files needed by Vite
    _DASHBOARD_CONFIG = [
        "index.html",
        "package.json",
        "vite.config.ts",
        "tsconfig.json",
        "tsconfig.node.json",
        "env.d.ts",
    ]

    # Public assets copied to public/build/
    _DASHBOARD_PUBLIC = native.glob(
        ["resources/static/**"],
        allow_empty = True,
    )

    # All sources and config that Vite needs
    _DASHBOARD_ALL = _DASHBOARD_SRCS + _DASHBOARD_CONFIG + _DASHBOARD_PUBLIC + [
        ":node_modules",
        "vite_build_wrapper.mjs",
    ]

    # ---------------------------------------------------------------------------
    # Vite build — hermetic with Vite 7 (Rollup-based)
    # ---------------------------------------------------------------------------

    # Wrapper binary for Vite build. Uses the programmatic API to avoid path
    # conflicts between npm_link_all_packages and js_binary entry points.
    js_binary(
        name = "vite_bin",
        entry_point = "vite_build_wrapper.mjs",
        data = [
            ":node_modules/vite",
        ],
        visibility = ["//visibility:public"],
    )

    # Hermetic Vite build: produces public/build/ as a Bazel output.
    js_run_binary(
        name = "dashboard_dist",
        srcs = _DASHBOARD_ALL,
        args = ["build"],
        chdir = native.package_name(),
        out_dirs = ["public/build"],
        tool = ":vite_bin",
        visibility = ["//visibility:public"],
    )

    # ---------------------------------------------------------------------------
    # Tests — hermetic, sandboxed, no manual tag
    # ---------------------------------------------------------------------------

    # Vitest unit tests — wrapper avoids path conflicts with npm_link_all_packages
    js_test(
        name = "vitest",
        args = ["run"],
        data = _DASHBOARD_SRCS + _DASHBOARD_CONFIG + [
            ":node_modules/vitest",
            ":node_modules/@inertiajs/vue3",
            ":node_modules/@inertiajs/vite",
            ":node_modules/vite",
            ":node_modules/vue",
            ":node_modules/jsdom",
            ":node_modules/@vue/test-utils",
            "vitest_wrapper.mjs",
        ],
        entry_point = "vitest_wrapper.mjs",
    )

    # TypeScript type checking with vue-tsc — wrapper avoids path conflicts
    js_test(
        name = "typecheck",
        args = ["--noEmit"],
        data = _DASHBOARD_SRCS + [
            "package.json",
            "tsconfig.json",
            "tsconfig.node.json",
            "env.d.ts",
            "vue_tsc_wrapper.mjs",
            # Direct dependencies needed for type resolution
            ":node_modules/vue-tsc",
            ":node_modules/@inertiajs/vue3",
            ":node_modules/typescript",
            ":node_modules/vue",
            ":node_modules/vue-router",
            ":node_modules/vue-i18n",
            ":node_modules/@lucide/vue",
            ":node_modules/@vueuse/core",
            ":node_modules/pinia",
            ":node_modules/vitest",
            ":node_modules/@vue/test-utils",
            ":node_modules/zod",
            ":node_modules/vee-validate",
            ":node_modules/@vee-validate/zod",
            ":node_modules/@tanstack/vue-table",
            ":node_modules/@iconify/vue",
            ":node_modules/@internationalized/date",
            ":node_modules/embla-carousel-vue",
            ":node_modules/reka-ui",
            ":node_modules/vaul-vue",
            ":node_modules/vue-input-otp",
            ":node_modules/vue-sonner",
            ":node_modules/tailwind-merge",
            ":node_modules/class-variance-authority",
            ":node_modules/clsx",
            ":node_modules/@iconify-json/simple-icons",
            ":node_modules/vite",
        ],
        entry_point = "vue_tsc_wrapper.mjs",
    )

    native.test_suite(
        name = "test_suite",
        tests = [
            ":typecheck",
            ":vitest",
        ],
    )
