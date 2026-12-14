const assert = require("node:assert/strict");
const test = require("node:test");
const pulumi = require("@pulumi/pulumi");
const { isRpcSecret, unwrapRpcSecret } = require("@pulumi/pulumi/runtime/rpc");
const { Hook } = require("../bin/hook");
const { Provider } = require("../bin/provider");
const { VirtualKey } = require("../bin/virtualKey");

const registrations = new Map();

const mocksReady = pulumi.runtime.setMocks({
    newResource(args) {
        registrations.set(args.name, args);
        return { id: args.name, state: args.inputs };
    },
    call(args) {
        return args.inputs;
    },
}, "project", "stack", false);

test("virtual key keeps budget and rate limits distinct", { timeout: 10000 }, async () => {
    await mocksReady;
    const key = new VirtualKey("budgeted", { maxBudgetCents: 1000, rpmLimit: 5000 });
    const values = await new Promise(resolve => {
        pulumi.all([key.maxBudgetCents, key.rpmLimit]).apply(resolve);
    });
    assert.deepEqual(values, [1000, 5000]);
});

test("provider registers each defined token as secret", { timeout: 10000 }, async () => {
    await mocksReady;
    const previous = process.env.BUSBAR_ADMIN_TOKEN;
    try {
        process.env.BUSBAR_ADMIN_TOKEN = "environment";
        const providers = [
            [new Provider("from-env"), "from-env", "environment"],
            [new Provider("explicit-empty", { token: "" }), "explicit-empty", ""],
            [new Provider("explicit", { token: "argument" }), "explicit", "argument"],
        ];
        delete process.env.BUSBAR_ADMIN_TOKEN;
        providers.push([new Provider("absent"), "absent", undefined]);

        for (const [provider, name, expected] of providers) {
            await new Promise(resolve => provider.id.apply(resolve));
            const registration = registrations.get(name);
            assert.equal(registration?.type, "pulumi:providers:busbar");
            const token = registration.inputs.token;
            assert.equal(Boolean(isRpcSecret(token)), expected !== undefined);
            assert.equal(unwrapRpcSecret(token), expected);
        }
    } finally {
        if (previous === undefined) {
            delete process.env.BUSBAR_ADMIN_TOKEN;
        } else {
            process.env.BUSBAR_ADMIN_TOKEN = previous;
        }
    }
});

test("hook reads back an unset onEmpty as undefined", { timeout: 10000 }, async () => {
    await mocksReady;
    const hook = Hook.get("existing-hook", "ranker");
    const onEmpty = await new Promise(resolve => hook.onEmpty.apply(resolve));
    assert.equal(onEmpty, undefined);
});
