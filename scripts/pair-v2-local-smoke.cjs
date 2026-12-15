const assert = require('node:assert/strict');
const fs = require('node:fs');
const { GearApi, generateCodeHash } = require('@gear-js/api');
const { Keyring } = require('@polkadot/api');
const { createKeyMulti, cryptoWaitReady } = require('@polkadot/util-crypto');
const { Sails, SailsProgram } = require('sails-js');
const { SailsIdlParser: LegacyParser } = require('sails-js-parser');
const { SailsIdlParser } = require('sails-js/parser');

const WASM_DIR = process.argv[2] || './contracts/target/wasm32-gear/release';
const TOKEN_DIR = process.argv[3];
const PORT = Number(process.env.RIVR_SMOKE_PORT || 29966);
assert(Number.isInteger(PORT) && PORT > 0 && PORT <= 65535, 'Invalid local RPC port');
const GAS = 450_000_000_000n;
const VARA = 1_000_000_000_000n;
const ZERO = '0x' + '00'.repeat(32);
const actor = (bytes) => '0x' + Buffer.from(bytes).toString('hex');

async function main() {
  await cryptoWaitReady();
  const api = await GearApi.create({ providerAddress: `ws://127.0.0.1:${PORT}`, noInitWarn: true });
  try {
    assert.equal((await api.rpc.system.chain()).toString(), 'Development');
    assert(TOKEN_DIR, 'Pass the legacy VFT fixture directory as the second argument');
    const version = (await api.rpc.system.version()).toString();
    const runtime = (await api.rpc.state.getRuntimeVersion()).specVersion.toNumber();
    const runtimeCodeHash = (await api.rpc.state.getStorageHash('0x3a636f6465')).toHex();
    console.log(JSON.stringify({ node: version, specVersion: runtime, runtimeCodeHash }));
    const keyring = new Keyring({ type: 'sr25519' });
    const alice = keyring.addFromUri('//Alice');
    const bob = keyring.addFromUri('//Bob');
    const admin = actor(createKeyMulti([alice.address, bob.address], 2));

    async function sign(tx, who = alice) {
      let unsubscribe;
      try {
        return await new Promise((resolve, reject) => {
          tx.signAndSend(who, ({ status, events, dispatchError }) => {
            if (dispatchError) reject(new Error(dispatchError.toString()));
            else if (status.isFinalized) resolve({ block: status.asFinalized, events });
          }).then(fn => { unsubscribe = fn; }, reject);
        });
      } finally {
        unsubscribe?.();
      }
    }

    async function verifyReply(receipt, program) {
      const queued = receipt.events.find(({ event }) => event.section === 'gear'
        && event.method === 'MessageQueued' && event.data[2].eq(program));
      assert(queued, 'Missing Gear dispatch');
      const id = queued.event.data[0];
      const firstBlock = (await api.rpc.chain.getHeader(receipt.block)).number.toNumber();
      let nextBlock = firstBlock;
      while (nextBlock <= firstBlock + 10) {
        const head = await api.rpc.chain.getFinalizedHead();
        const height = (await api.rpc.chain.getHeader(head)).number.toNumber();
        if (height < nextBlock) {
          await new Promise(resolve => setTimeout(resolve, 750));
          continue;
        }
        const blockHash = await api.rpc.chain.getBlockHash(nextBlock++);
        const view = await api.at(blockHash);
        const events = await view.query.system.events();
        const reply = events.find(({ event }) => {
          if (event.section !== 'gear' || event.method !== 'UserMessageSent') return false;
          const { message } = event.data;
          return message.source.eq(program) && message.details.isSome && message.details.unwrap().to.eq(id);
        });
        if (reply) {
          const { message } = reply.event.data;
          assert(message.details.unwrap().code.isSuccess, message.payload.toHuman());
          return { blockHash, payload: message.payload.toHex() };
        }
      }
      assert.fail(`No matching reply for ${id.toHex()}`);
    }

    // Optional independent queue check. Both programs are test-only and hold no tokens.
    if (process.env.RIVR_QUEUE_WASM) {
      const probe = fs.readFileSync(process.env.RIVR_QUEUE_WASM);
      const codeId = generateCodeHash(probe);
      if (!(await api.code.exists(codeId))) await sign(api.tx.gear.uploadCode(actor(probe)));
      async function deployProbe() {
        const { programId, extrinsic } = api.program.create({
          codeId, initPayload: '0x', gasLimit: 100_000_000_000n,
        });
        await sign(extrinsic);
        return programId;
      }
      const observer = await deployProbe();
      const peer = await deployProbe();
      const readTimes = async payload => {
        const tx = api.tx.gear.sendMessage(observer, payload, GAS, 0, true);
        const reply = await verifyReply(await sign(tx), observer);
        const bytes = Buffer.from(reply.payload.slice(2), 'hex');
        assert.equal(bytes.length, 16);
        return [0,4,8,12].map(offset => bytes.readUInt32LE(offset));
      };
      const [sent, timeout, early, before] = await readTimes(peer);
      assert.equal(timeout, sent + 2);
      assert.deepEqual([early,before], [0,0]);
      const until = Date.now() + 90_000;
      while ((await api.rpc.chain.getHeader(await api.rpc.chain.getFinalizedHead())).number.toNumber() < sent+9) {
        assert(Date.now() < until, 'Queue finality timeout');
        await new Promise(resolve => setTimeout(resolve, 750));
      }
      const [start, expired, received, count] = await readTimes(actor(Buffer.from('times')));
      assert.deepEqual([start, expired, count], [sent, timeout, 1]);
      assert(received >= sent+6 && received > timeout);
      console.log(JSON.stringify({ observer, peer, sent, timeout, received, count }));
    }

    const parser = new SailsIdlParser();
    await parser.init();
    function load(name) {
      const idl = fs.readFileSync(`${WASM_DIR}/${name}.idl`, 'utf8');
      const wasm = fs.readFileSync(`${WASM_DIR}/${name}.opt.wasm`);
      return { program: new SailsProgram(parser.parse(idl)).setApi(api), wasm, code: generateCodeHash(wasm) };
    }
    const pair = load('pair');
    const factory = load('factory');
    if (!(await api.code.exists(pair.code))) await sign(api.tx.gear.uploadCode(actor(pair.wasm)));
    console.log('Pair code uploaded', pair.code);
    const config = {
      gas_for_token_ops: 20_000_000_000n,
      gas_for_reply_deposit: 20_000_000_000n,
      reply_timeout: 100,
      gas_for_full_tx: 330_000_000_000n,
      gas_for_pair_creation: 200_000_000_000n,
      gas_to_change_fee_to: 20_000_000_000n,
    };
    const deployment = await factory.program.ctors.New.fromCode(factory.wasm, pair.code, admin, ZERO, config, ZERO)
      .withAccount(alice).withGas(GAS).signAndSend();
    await deployment.isFinalized;
    const factoryId = factory.program.programId;
    console.log('Factory initialized', factoryId);
    const f = factory.program.services.Factory;
    const call = (query, ...args) => query(...args).withAddress(alice.address).call();
    assert.deepEqual(await call(f.queries.Admins), [admin]);
    const legacyParser = await LegacyParser.new();
    const legacyIdl = fs.readFileSync(`${TOKEN_DIR}/extended_vft.idl`, 'utf8');
    const legacyWasm = fs.readFileSync(`${TOKEN_DIR}/extended_vft.opt.wasm`);
    const legacyCode = generateCodeHash(legacyWasm);
    if (!(await api.code.exists(legacyCode))) await sign(api.tx.gear.uploadCode(actor(legacyWasm)));

    function vftClient() {
      return new Sails(legacyParser).parseIdl(legacyIdl).setApi(api);
    }

    async function deployToken(symbol) {
      const client = vftClient();
      const { programId, extrinsic } = api.program.create({
        codeId: legacyCode,
        initPayload: client.ctors.New.encodePayload(symbol, symbol, 6),
        gasLimit: 100_000_000_000n,
      });
      const receipt = await sign(extrinsic);
      const query = client.setProgramId(programId).services.Vft.queries.Name;
      let height = (await api.rpc.chain.getHeader(receipt.block)).number.toNumber();
      const last = height + 10;
      let lastError;
      while (height <= last) {
        const head = await api.rpc.chain.getFinalizedHead();
        if ((await api.rpc.chain.getHeader(head)).number.toNumber() < height) {
          await new Promise(resolve => setTimeout(resolve, 750));
          continue;
        }
        try {
          assert.equal(await query().withAddress(alice.address).atBlock(head.toHex()).call(), symbol);
          return programId;
        } catch (error) {
          lastError = error;
          height = (await api.rpc.chain.getHeader(head)).number.toNumber() + 1;
        }
      }
      throw lastError;
    }

    const tokenA = await deployToken('TKA');
    const tokenB = await deployToken('TKB');
    console.log('Legacy VFT test tokens initialized', tokenA, tokenB);
    const [token0, token1] = [tokenA, tokenB].sort();
    const create = api.tx.gear.sendMessage(factoryId, f.functions.CreatePair.encodePayload(token0, token1), GAS, VARA, true);
    const created = await verifyReply(await sign(create), factoryId);
    const pairId = await call(f.queries.GetPair, token0, token1);
    assert.notEqual(pairId, ZERO);
    assert.equal(f.functions.CreatePair.decodeResult(created.payload), pairId);
    console.log('Pair initialized', pairId);
    pair.program.setProgramId(pairId);
    const p = pair.program.services.Pair;
    assert.deepEqual(await call(p.queries.Admins), [admin]);
    assert.equal(await call(f.queries.FeeTo), ZERO);
    assert.equal(await call(p.queries.FeeTo), ZERO);
    const pairConfig = await call(p.queries.Config);
    assert.equal(Number(pairConfig.reply_timeout), 100);
    assert.equal(await call(pair.program.services.Vft.queries.IsPaused), false);
    assert.equal(pair.program.services.Vft.functions.Pause, undefined);

    const tokens = [token0, token1].map(id => ({
      id, ...vftClient().setProgramId(id).services.Vft,
    }));
    const lp = pair.program.services.Vft;
    const owner = actor(alice.publicKey);
    const recipient = actor(bob.publicKey);
    const minted = 1_000_000_000n;
    const seed = 100_000_000n;
    const lockedLp = 1_000n;

    const send = (target, method, args, gas = GAS) =>
      api.tx.gear.sendMessage(target, method.encodePayload(...args), gas, 0, true);
    async function submitTokens(method, ...args) {
      const receipt = await sign(api.tx.utility.batchAll(tokens.map(token =>
        send(token.id, token.functions[method], args, 30_000_000_000n))));
      for (const token of tokens) {
        const { payload } = await verifyReply(receipt, token.id);
        assert.equal(token.functions[method].decodeResult(payload), true);
      }
    }

    async function snapshot(label) {
      const block = (await api.rpc.chain.getFinalizedHead()).toHex();
      const query = (fn, ...args) => fn(...args).withAddress(alice.address).atBlock(block).call();
      const balances = async account =>
        Promise.all(tokens.map(async token => BigInt(await query(token.queries.BalanceOf, account))));
      const lock = await query(p.queries.Lock);
      const variant = typeof lock === 'string' ? lock : Object.keys(lock)[0];
      assert.equal(variant.toLowerCase(), 'free', `${label}: pair lock`);
      assert.equal(await query(lp.queries.IsPaused), false, `${label}: LP pause`);
      const state = {
        label,
        block,
        lock: variant,
        user: await balances(owner),
        pair: await balances(pairId),
        recipient: await balances(recipient),
        reserves: (await query(p.queries.GetReserves)).map(BigInt),
        lpSupply: BigInt(await query(lp.queries.TotalSupply)),
        userLp: BigInt(await query(lp.queries.BalanceOf, owner)),
        migrated: await query(p.queries.Migrated),
      };
      console.log(JSON.stringify(state, (_, value) => typeof value === 'bigint' ? value.toString() : value));
      return state;
    }

    async function operation(method, ...args) {
      const tx = send(pairId, p.functions[method], args, 396_000_000_000n);
      const { payload } = await verifyReply(await sign(tx), pairId);
      assert.deepEqual(p.functions[method].decodeResult(payload), { ok: null });
    }

    assert.deepEqual(await call(p.queries.GetTokens), [token0, token1]);
    await submitTokens('Mint', owner, minted);
    await submitTokens('Approve', pairId, minted);
    const initial = await snapshot('initial');
    assert.deepEqual(initial.user, [minted, minted]);
    assert.deepEqual(initial.pair, [0n, 0n]);
    assert.deepEqual(initial.reserves, [0n, 0n]);
    assert.equal(initial.lpSupply, 0n);

    const deadline = () => BigInt(Date.now() + 15 * 60_000);
    await operation('AddLiquidity', seed, seed, seed, seed, deadline());
    const added = await snapshot('add');
    assert.deepEqual(added.reserves, [seed, seed]);
    assert.deepEqual(added.pair, added.reserves);
    assert.deepEqual(added.user, [minted - seed, minted - seed]);
    assert.equal(added.lpSupply, seed);
    assert.equal(added.userLp, seed - lockedLp);

    const amountIn = 1_000_000n;
    const quote = BigInt(await call(p.queries.GetAmountOut, amountIn, true));
    const expectedOut = amountIn * 997n * seed / (seed * 1000n + amountIn * 997n);
    assert.equal(quote, expectedOut);
    await operation('SwapExactTokensForTokens', amountIn, quote, true, deadline());
    const swapped = await snapshot('swap');
    assert.deepEqual(swapped.reserves, [seed + amountIn, seed - quote]);
    assert.deepEqual(swapped.pair, swapped.reserves);
    assert.deepEqual(swapped.user, [added.user[0] - amountIn, added.user[1] + quote]);
    assert.equal(swapped.lpSupply, added.lpSupply);

    const burn = swapped.userLp / 2n;
    const returned = swapped.reserves.map(reserve => reserve * burn / swapped.lpSupply);
    await operation('RemoveLiquidity', burn, ...returned, deadline());
    const removed = await snapshot('remove');
    assert.deepEqual(removed.reserves, swapped.reserves.map((value, i) => value - returned[i]));
    assert.deepEqual(removed.pair, removed.reserves);
    assert.deepEqual(removed.user, swapped.user.map((value, i) => value + returned[i]));
    assert.equal(removed.lpSupply, swapped.lpSupply - burn);
    assert.equal(removed.userLp, swapped.userLp - burn);

    await sign(api.tx.balances.transferKeepAlive(admin, 1_000n * VARA));
    const migrate = send(pairId, p.functions.MigrateAllLiquidity, [recipient], 450_000_000_000n);
    const { weight } = await migrate.paymentInfo(admin);
    const approval = await sign(api.tx.multisig.approveAsMulti(2, [bob.address], null, migrate.method.hash, weight));
    const opened = approval.events.find(({ event }) => api.events.multisig.NewMultisig.is(event));
    assert(opened);
    const timepoint = { height: (await api.rpc.chain.getHeader(approval.block)).number, index: opened.phase.asApplyExtrinsic };
    const receipt = await sign(api.tx.multisig.asMulti(2, [alice.address], timepoint, migrate.method, weight), bob);
    const executed = receipt.events.find(({ event }) => api.events.multisig.MultisigExecuted.is(event));
    assert(executed, 'Missing MultisigExecuted event');
    const result = executed.event.data.result;
    if (result.isErr && result.asErr.isModule) {
      const error = api.registry.findMetaError(result.asErr.asModule);
      assert.fail(`MigrateAllLiquidity dispatch failed: ${error.section}.${error.name}`);
    }
    assert(result.isOk, `MigrateAllLiquidity dispatch failed: ${result.toString()}`);
    const migrationReply = await verifyReply(receipt, pairId);
    assert.deepEqual(p.functions.MigrateAllLiquidity.decodeResult(migrationReply.payload), { ok: null });
    const migrated = await snapshot('migrate');
    assert.equal(migrated.migrated, true);
    assert.deepEqual(migrated.reserves, [0n, 0n]);
    assert.deepEqual(migrated.pair, [0n, 0n]);
    assert.deepEqual(migrated.recipient, removed.recipient.map((value, i) => value + removed.pair[i]));
    assert.deepEqual(migrated.user, removed.user);
    assert.equal(migrated.lpSupply, removed.lpSupply);
    assert.equal(migrated.userLp, removed.userLp);
    console.log(JSON.stringify({ admin, factoryId, pairId, factoryCodeId: factory.code, pairCodeId: pair.code, vftCodeId: legacyCode }));

  } finally {
    await api.disconnect();
  }
}

const timer = setTimeout(() => { console.error('Local smoke timed out'); process.exit(1); }, 600_000);
main().catch(error => { console.error(error); process.exitCode = 1; }).finally(() => clearTimeout(timer));
