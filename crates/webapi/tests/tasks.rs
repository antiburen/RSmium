//! `scheduler` y `TaskController`, `Observable` y `EventTarget.when`, `ReportingObserver` y
//! `requestAnimationFrame` en workers. Los ordenes son los de Chrome 159.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::Window;
use std::time::{Duration, Instant};

/// Corre `body` como una funcion asincrona y da lo que devuelve. El reloj del `Host` avanza a
/// mano cuando no queda nada listo.
fn run(w: &mut Window, shared: &Shared, body: &str) -> String {
    let code =
        format!("{ASSERT}\nself.out = undefined; (async () => {{ {body}\n }})().then(v => out = String(v), e => out = 'ERR ' + e + ' ' + e.stack); 'ok'");
    js(w, &code);
    for _ in 0..10_000 {
        w.run_tasks(1000);
        let out = js(w, "typeof out === 'string' ? out : '\\u0000'");
        if out != "\0" {
            assert!(!out.starts_with("ERR "), "{out}");
            return out;
        }
        shared.now.set(shared.now.get() + 1.0);
    }
    panic!("no termino: {:?}", shared.console.borrow());
}

/// Lo mismo en una ventana nueva.
fn fresh(body: &str) -> String {
    let (mut w, shared) = window();
    run(&mut w, &shared, body)
}

const LOG: &str = "const log = [], done = [];
    const P = (n, o) => done.push(scheduler.postTask(() => { log.push(n); }, o));
    const rest = () => new Promise(r => setTimeout(r, 50));";

#[test]
fn post_task_priorities_among_the_other_tasks() {
    let out = fresh(&format!(
        "{LOG}
        setTimeout(() => log.push('timeout0'), 0);
        const mc = new MessageChannel(); mc.port1.onmessage = () => log.push('msg'); mc.port2.postMessage(1);
        P('bg', {{ priority: 'background' }});
        P('uv', {{}});
        P('ub', {{ priority: 'user-blocking' }});
        P('uv2', {{ priority: 'user-visible' }});
        P('ub2', {{ priority: 'user-blocking' }});
        setTimeout(() => log.push('timeout0b'), 0);
        Promise.resolve().then(() => log.push('micro'));
        await Promise.all(done); await rest();
        return log.join(' ');"
    ));
    assert_eq!(out, "micro ub ub2 timeout0 msg uv uv2 timeout0b bg");
}

#[test]
fn yield_continues_ahead_of_its_own_priority() {
    let out = fresh(&format!(
        "{LOG}
        const out = [];
        for (const priority of ['user-blocking', 'user-visible', 'background']) {{
            log.length = 0;
            await scheduler.postTask(async () => {{
                setTimeout(() => log.push('timeout'), 0);
                P('ub', {{ priority: 'user-blocking' }}); P('uv', {{}}); P('bg', {{ priority: 'background' }});
                log.push('a'); await scheduler.yield(); log.push('b');
                // La continuacion hereda: otra vez lo mismo.
                await scheduler.yield(); log.push('c');
            }}, {{ priority }});
            await rest();
            out.push(log.join(' '));
        }}
        log.length = 0;
        setTimeout(async () => {{ P('uv', {{}}); setTimeout(() => log.push('t'), 0); log.push('a'); await scheduler.yield(); log.push('b'); }}, 0);
        await rest();
        out.push(log.join(' '));
        return out.join('|');"
    ));
    assert_eq!(out, "a b c ub timeout uv bg|a ub b c timeout uv bg|a ub timeout uv b c bg|a b uv t");
}

#[test]
fn delayed_and_aborted_tasks() {
    let out = fresh(&format!(
        "{LOG}
        await Promise.all([
            scheduler.postTask(() => log.push('d20'), {{ delay: 20, priority: 'user-blocking' }}),
            scheduler.postTask(() => log.push('d0')),
            new Promise(r => setTimeout(() => {{ log.push('t10'); r(); }}, 10)),
        ]);
        eq(log.join(' '), 'd0 t10 d20');
        const c = new TaskController();
        const p = scheduler.postTask(() => log.push('nunca'), {{ signal: c.signal }});
        const late = scheduler.postTask(() => log.push('nunca'), {{ signal: c.signal, delay: 5 }});
        c.abort();
        for (const q of [p, late]) eq(await q.then(() => 'ran', e => e.name + ':' + e.message), 'AbortError:signal is aborted without reason');
        const a = new AbortController(); a.abort('porque');
        eq(await scheduler.postTask(() => 1, {{ signal: a.signal }}).catch(e => e), 'porque');
        // Un abort dentro de la tarea rechaza su continuacion.
        const b = new AbortController();
        eq(await scheduler.postTask(async () => {{ b.abort('dentro'); await scheduler.yield(); }}, {{ signal: b.signal }}).catch(e => e), 'dentro');
        await rest();
        eq(log.indexOf('nunca'), -1);
        eq(await scheduler.postTask(() => 42), 42);
        eq(await scheduler.postTask(() => Promise.resolve(7)), 7);
        eq(await scheduler.postTask(() => {{ throw new RangeError('x'); }}).catch(e => e.name), 'RangeError');
        return 'ok';"
    ));
    assert_eq!(out, "ok");
}

/// Los plazos del navegador no se quitan adivinando su numero con `clearTimeout`.
#[test]
fn a_page_cannot_cancel_the_browser_timers() {
    let out = fresh(
        "const signal = AbortSignal.timeout(5);
        const task = scheduler.postTask(() => 'tarea', { delay: 5 });
        let ran = false;
        const mine = setTimeout(() => ran = true, 1);
        for (let i = 0; i < 1000; i++) { clearTimeout(i); clearInterval(i); }
        eq(await task, 'tarea');
        await new Promise(r => setTimeout(r, 10));
        assert(signal.aborted, 'AbortSignal.timeout');
        assert(!ran, 'los de la pagina si');
        return 'ok';",
    );
    assert_eq!(out, "ok");
}

#[test]
fn a_task_controller_moves_what_follows_its_signal() {
    let out = fresh(&format!(
        "{LOG}
        const c = new TaskController({{ priority: 'background' }});
        assert(c instanceof AbortController && c.signal instanceof AbortSignal && c.signal instanceof TaskSignal);
        eq(String(c.signal), '[object TaskSignal]'); eq(c.signal.priority, 'background');
        let seen = '', again = '';
        c.signal.onprioritychange = e => {{
            seen += [e.constructor.name, e.type, e.previousPriority, e.target.priority, e.isTrusted].join();
            try {{ c.setPriority('background'); }} catch (x) {{ again = x.name; }}
        }};
        const follower = TaskSignal.any([], {{ priority: c.signal }});
        const fixed = TaskSignal.any([new AbortController().signal]);
        eq(follower.priority, 'background'); eq(fixed.priority, 'user-visible');
        P('moved', {{ signal: c.signal }}); P('uv', {{}}); P('explicit', {{ signal: c.signal, priority: 'background' }});
        c.setPriority('user-blocking');
        c.setPriority('user-blocking');
        await Promise.all(done);
        eq(log.join(' '), 'moved uv explicit');
        eq(seen, 'TaskPriorityChangeEvent,prioritychange,background,user-blocking,true');
        eq(again, 'NotAllowedError');
        eq(follower.priority, 'user-blocking'); eq(fixed.priority, 'user-visible');
        const d = new TaskController();
        const any = TaskSignal.any([d.signal], {{ priority: 'user-blocking' }});
        d.abort('fin');
        eq(any.reason, 'fin'); eq(any.priority, 'user-blocking');
        return 'ok';"
    ));
    assert_eq!(out, "ok");
}

#[test]
fn scheduler_shape_and_errors() {
    let out = fresh(
        "const d = Object.getOwnPropertyDescriptor(window, 'scheduler');
        assert(d.get && d.set && d.enumerable && d.configurable);
        assert(scheduler === scheduler && scheduler instanceof Scheduler);
        eq(Object.keys(Scheduler.prototype).join(), 'postTask,yield');
        eq(Object.keys(TaskController.prototype).join(), 'setPriority');
        eq(Object.keys(TaskSignal.prototype).sort().join(), 'onprioritychange,priority');
        eq([Scheduler.prototype.postTask.length, Scheduler.prototype.yield.length, TaskController.length, TaskPriorityChangeEvent.length, TaskSignal.any.length].join(), '1,0,0,2,1');
        const msg = async f => { try { await f(); return 'ok'; } catch (e) { return e.constructor.name + ': ' + e.message; } };
        const pre = \"TypeError: Failed to execute 'postTask' on 'Scheduler': \";
        eq(await msg(() => scheduler.postTask()), pre + '1 argument required, but only 0 present.');
        eq(await msg(() => scheduler.postTask(1)), pre + \"parameter 1 is not of type 'Function'.\");
        eq(await msg(() => scheduler.postTask(() => 1, { priority: 'x' })), pre + \"Failed to read the 'priority' property from 'SchedulerPostTaskOptions': The provided value 'x' is not a valid enum value of type TaskPriority.\");
        eq(await msg(() => scheduler.postTask(() => 1, { delay: -1 })), pre + \"Failed to read the 'delay' property from 'SchedulerPostTaskOptions': Value is outside the 'unsigned long long' value range.\");
        eq(await msg(() => scheduler.postTask(() => 1, { signal: {} })), pre + \"Failed to read the 'signal' property from 'SchedulerPostTaskOptions': Failed to convert value to 'AbortSignal'.\");
        eq(await msg(() => scheduler.yield.call({})), \"TypeError: Failed to execute 'yield' on 'Scheduler': Illegal invocation\");
        eq(await msg(() => new TaskSignal()), \"TypeError: Failed to construct 'TaskSignal': Illegal constructor\");
        eq(await msg(() => new Scheduler()), \"TypeError: Failed to construct 'Scheduler': Illegal constructor\");
        eq(await msg(() => new TaskController().setPriority()), \"TypeError: Failed to execute 'setPriority' on 'TaskController': 1 argument required, but only 0 present.\");
        eq(new TaskPriorityChangeEvent('a', { previousPriority: 'background' }).previousPriority, 'background');
        eq(String(scheduler.postTask), 'function postTask() { [native code] }');
        window.scheduler = 5; eq(scheduler, 5);
        return 'ok';",
    );
    assert_eq!(out, "ok");
}

#[test]
fn observables_share_their_producer_and_close_in_order() {
    let out = fresh(
        "const log = [];
        const o = new Observable(function (s) {
            'use strict'; eq(this, undefined); assert(s.active);
            s.addTeardown(() => log.push('td1')); s.addTeardown(() => log.push('td2'));
            s.signal.addEventListener('abort', () => log.push('abort ' + s.signal.reason.name));
            s.next(1); s.next(2); s.complete(); s.next(3); log.push('after ' + s.active);
        });
        o.subscribe({ next: v => log.push('n' + v), complete: () => log.push('done') });
        eq(log.join(' | '), 'n1 | n2 | abort AbortError | td2 | td1 | done | after false');
        log.length = 0;
        let ref, starts = 0;
        const c = new AbortController(), d = new AbortController();
        const shared = new Observable(s => { starts++; ref = s; s.addTeardown(() => log.push('td')); });
        shared.subscribe(v => log.push('a' + v), { signal: c.signal });
        shared.subscribe(v => log.push('b' + v), { signal: d.signal });
        ref.next(1); c.abort('r'); ref.next(2);
        eq(log.join(' '), 'a1 b1 b2'); eq(starts, 1); assert(ref.active);
        d.abort('s'); assert(!ref.active); eq(ref.signal.reason, 's'); eq(log.join(' '), 'a1 b1 b2 td');
        log.length = 0;
        const errors = [];
        window.onerror = m => (errors.push(m), true);
        new Observable(s => { s.error(new Error('nohandler')); }).subscribe();
        new Observable(() => { throw new Error('thrown'); }).subscribe({ error: e => log.push('e:' + e.message) });
        new Observable(s => { s.next(1); }).subscribe(() => { throw new Error('innext'); });
        new Observable(s => { s.complete(); s.error(new Error('late')); }).subscribe();
        window.onerror = null;
        eq(log.join(), 'e:thrown');
        eq(errors.join(' ; '), 'Uncaught Error: nohandler ; Uncaught Error: innext ; Uncaught Error: late');
        return 'ok';",
    );
    assert_eq!(out, "ok");
}

#[test]
fn observable_operators() {
    let out = fresh(
        "const s = async o => String(await o.toArray());
        const from = v => Observable.from(v);
        eq(await s(from([1, 2, 3, 4, 5]).filter(v => v % 2).map((v, i) => v * 10 + i)), '10,31,52');
        eq(await s(from([1, 2, 3, 4]).take(2)), '1,2');
        eq(await s(from([1, 2, 3, 4]).drop(2)), '3,4');
        eq(await s(from([1, 2]).take(0)), '');
        eq(await s(from([1, 2]).flatMap((v, i) => [v, v + i])), '1,2,2,4');
        // Como en Chrome, `flatMap` y `switchMap` cuentan desde 1; los demas, desde 0.
        eq(await s(from([10, 20]).flatMap((v, i) => [i])), '1,2'); eq(await s(from([10, 20]).switchMap((v, i) => [i])), '1,2');
        eq(await s(from([10, 20]).map((v, i) => i)), '0,1');
        eq(await s(from([1, 2]).switchMap(v => Promise.resolve(v * 3))), '6');
        eq(await from([1, 2, 3]).first(), 1); eq(await from([1, 2, 3]).last(), 3);
        eq(await from([1, 2, 3]).find(v => v > 1), 2); eq(await from([1, 2, 3]).some(v => v > 2), true);
        eq(await from([1, 2, 3]).every(v => v > 0), true); eq(await from([1, 2, 3]).every(v => v > 1), false);
        eq(await from([1, 2, 3]).reduce((a, b) => a + b), 6); eq(await from([1, 2, 3]).reduce((a, b) => a + b, 10), 16);
        eq(await from([]).first().catch(e => e.name + ':' + e.message), 'RangeError:No values in Observable');
        eq(await from([]).last().catch(e => e.name + ':' + e.message), 'RangeError:No values in Observable');
        eq(await from([]).reduce((a) => a).catch(e => e.name + ':' + e.message), 'TypeError:Reduce of empty array with no initial value');
        const fe = []; eq(await from([1, 2]).forEach(v => fe.push(v)), undefined); eq(fe.join(), '1,2');
        eq(await from([1, 2]).forEach(() => { throw 'no'; }).catch(e => e), 'no');
        // Un iterable infinito: al tener el primero se deja de pedir, y el iterador se cierra.
        let closed = 0;
        const endless = { [Symbol.iterator]() { let n = 0; return { next: () => ({ value: n++, done: false }), return() { closed++; return {}; } }; } };
        eq(await from(endless).first(), 0); eq(closed, 1);
        eq(await s(from(endless).take(3)), '0,1,2'); eq(closed, 2);
        async function* g() { yield 'x'; yield 'y'; }
        eq(await s(from(g())), 'x,y');
        eq(await s(from(Promise.resolve(5))), '5');
        const o = from([1]); assert(from(o) === o);
        for (const bad of [5, null, 'ab', {}]) {
            let m = ''; try { from(bad); } catch (e) { m = e.message; }
            eq(m, \"Failed to execute 'from' on 'Observable': Cannot convert value to an Observable. Input value must be an Observable, async iterable, iterable, or Promise.\");
        }
        const chain = [];
        await new Promise(done => new Observable(x => { x.error(1); }).catch(e => [e, 2]).finally(() => chain.push('fin'))
            .inspect({ next: v => chain.push('i' + v), complete: () => chain.push('ic'), subscribe: () => chain.push('is'), abort: () => chain.push('ia') })
            .subscribe({ next: v => chain.push('n' + v), complete: () => { chain.push('c'); done(); } }));
        eq(chain.join(' '), 'is i1 n1 i2 n2 fin ic c');
        const tu = [];
        let push, stop;
        new Observable(x => { push = v => x.next(v); x.addTeardown(() => tu.push('td')); }).takeUntil(new Observable(x => { stop = () => x.next(0); })).subscribe({ next: v => tu.push(v), complete: () => tu.push('c') });
        push(1); stop(); push(2);
        eq(tu.join(' '), '1 td c');
        const stopped = new AbortController(); stopped.abort('ya');
        eq(await from([1]).toArray({ signal: stopped.signal }).catch(e => e), 'ya');
        const mid = new AbortController();
        const never = new Observable(() => {}).first({ signal: mid.signal }); mid.abort('luego');
        eq(await never.catch(e => e), 'luego');
        return 'ok';",
    );
    assert_eq!(out, "ok");
}

#[test]
fn when_observes_events_until_the_subscriber_leaves() {
    let out = fresh(
        "const b = document.createElement('button'), seen = [], c = new AbortController();
        const clicks = b.when('click', { passive: true });
        assert(clicks instanceof Observable);
        clicks.map(e => e.type + e.eventPhase).subscribe(v => seen.push(v), { signal: c.signal });
        b.click(); b.click(); c.abort(); b.click();
        eq(seen.join(' '), 'click2 click2');
        eq(await (async () => { const p = window.when('x').first(); dispatchEvent(new Event('x')); return (await p).type; })(), 'x');
        eq(EventTarget.prototype.when.length, 1); assert(Object.keys(EventTarget.prototype).includes('when'));
        eq(String(EventTarget.prototype.when), 'function when() { [native code] }');
        const msg = f => { try { f(); return 'ok'; } catch (e) { return e.constructor.name + ': ' + e.message; } };
        eq(msg(() => b.when()), \"TypeError: Failed to execute 'when' on 'EventTarget': 1 argument required, but only 0 present.\");
        eq(msg(() => EventTarget.prototype.when.call({}, 'x')), 'TypeError: Illegal invocation');
        eq(msg(() => new Observable()), \"TypeError: Failed to construct 'Observable': 1 argument required, but only 0 present.\");
        eq(msg(() => new Subscriber()), \"TypeError: Failed to construct 'Subscriber': Illegal constructor\");
        eq(msg(() => clicks.subscribe(5)), \"TypeError: Failed to execute 'subscribe' on 'Observable': The provided value is not of type '(Observer or ObserverCallback)'.\");
        eq(msg(() => clicks.map(1)), \"TypeError: Failed to execute 'map' on 'Observable': parameter 1 is not of type 'Function'.\");
        eq(msg(() => Observable.prototype.map.call({}, x => x)), 'TypeError: Illegal invocation');
        eq(Object.keys(Observable.prototype).length, 19); eq(Object.keys(Subscriber.prototype).length, 6);
        eq(['subscribe', 'takeUntil', 'toArray', 'first', 'inspect', 'reduce', 'forEach'].map(n => Observable.prototype[n].length).join(), '0,1,0,0,0,1,1');
        return 'ok';",
    );
    assert_eq!(out, "ok");
}

#[test]
fn reporting_observers_receive_csp_violations() {
    let out = fresh(
        "const got = [];
        const o = new ReportingObserver(function (reports, observer) { got.push([this === o, observer === o, reports]); });
        o.observe(); o.observe();
        const m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; m.content = \"script-src 'unsafe-inline'\"; document.head.appendChild(m);
        let events = 0; document.addEventListener('securitypolicyviolation', () => events++);
        try { eval('1'); } catch (e) {}
        await new Promise(r => setTimeout(r, 20));
        eq(events, 1); eq(got.length, 1);
        const [self_, same, reports] = got[0];
        assert(self_ && same); eq(reports.length, 1);
        const r = reports[0];
        eq(String(r), '[object Report]'); eq(typeof Report, 'undefined');
        eq(r.type, 'csp-violation'); eq(r.url, 'https://example.test/dir/page.html');
        assert(r.body instanceof CSPViolationReportBody && r.body instanceof ReportBody && r.body === r.body);
        const j = JSON.parse(JSON.stringify(r));
        eq(Object.keys(j).join(), 'type,url,body');
        eq(Object.keys(j.body).join(), 'sourceFile,lineNumber,columnNumber,documentURL,referrer,blockedURL,effectiveDirective,originalPolicy,sample,disposition,statusCode');
        eq(r.body.blockedURL, 'eval'); eq(r.body.effectiveDirective, 'script-src'); eq(r.body.originalPolicy, \"script-src 'unsafe-inline'\");
        eq(r.body.disposition, 'enforce'); eq(r.body.statusCode, 200);
        // Los anteriores, solo al pedirlos; y por tipo.
        const late = [];
        new ReportingObserver(rs => late.push('b' + rs.length + rs[0].type), { buffered: true }).observe();
        new ReportingObserver(() => late.push('otro'), { types: ['deprecation'], buffered: true }).observe();
        new ReportingObserver(() => late.push('nuevos')).observe();
        const taken = new ReportingObserver(() => late.push('tomado'), { buffered: true, types: [] });
        taken.observe(); eq(taken.takeRecords().length, 1); eq(taken.takeRecords().length, 0); taken.disconnect();
        await new Promise(r => setTimeout(r, 20));
        eq(late.join(), 'b1csp-violation');
        o.disconnect();
        try { eval('2'); } catch (e) {}
        await new Promise(r => setTimeout(r, 20));
        eq(got.length, 1);
        const msg = f => { try { f(); return 'ok'; } catch (e) { return e.constructor.name + ': ' + e.message; } };
        const pre = \"TypeError: Failed to construct 'ReportingObserver': \";
        eq(msg(() => new ReportingObserver()), pre + '1 argument required, but only 0 present.');
        eq(msg(() => new ReportingObserver(1)), pre + \"parameter 1 is not of type 'Function'.\");
        eq(msg(() => new ReportingObserver(() => {}, { types: 5 })), pre + \"Failed to read the 'types' property from 'ReportingObserverOptions': The provided value cannot be converted to a sequence.\");
        eq(msg(() => new ReportBody()), \"TypeError: Failed to construct 'ReportBody': Illegal constructor\");
        eq(msg(() => ReportingObserver.prototype.observe.call({})), 'TypeError: Illegal invocation');
        eq(Object.keys(ReportingObserver.prototype).join(), 'observe,disconnect,takeRecords'); eq(ReportingObserver.length, 1);
        return 'ok';",
    );
    assert_eq!(out, "ok");
}

/// Un informe anterior a que la pagina toque nada de esto tambien se guarda.
#[test]
fn reports_are_kept_before_anything_is_loaded() {
    let out = fresh(
        "const m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; m.content = \"script-src 'unsafe-inline'\"; document.head.appendChild(m);
        for (let i = 0; i < 105; i++) { try { eval(String(i)); } catch (e) {} }
        await new Promise(r => setTimeout(r, 20));
        const o = new ReportingObserver(() => {}, { buffered: true });
        o.observe();
        return o.takeRecords().length;",
    );
    assert_eq!(out, "100");
}

/// Pasados los cien, el mas antiguo se descarta sin llamar a nada que la pagina pueda haber
/// cambiado.
#[test]
fn the_report_list_never_reaches_the_page() {
    let out = fresh(
        "const m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; m.content = \"connect-src 'none'\"; document.head.appendChild(m);
        let taken = 0;
        for (const name of ['shift', 'push', 'splice', 'slice', 'concat']) {
            const real = Array.prototype[name];
            Array.prototype[name] = function (...args) {
                if (this.length > 0 && typeof this[0] === 'object' && this[0] !== null && this[0].type === 'csp-violation') taken++;
                return Reflect.apply(real, this, args);
            };
        }
        for (let i = 0; i < 105; i++) fetch('/r' + i).catch(() => {});
        await new Promise(r => setTimeout(r, 20));
        const o = new ReportingObserver(() => {}, { buffered: true });
        o.observe();
        const all = o.takeRecords();
        return [taken, all.length, all[0].body.blockedURL, all[99].body.blockedURL].join(' ');",
    );
    assert_eq!(out, "0 100 https://example.test/r5 https://example.test/r104");
}

/// Muchas en una cola, con abortadas entre medias y un cambio de prioridad que las mezcla con
/// otras: corren las vivas, en el orden en que entraron.
#[test]
fn long_queues_keep_their_order_through_aborts_and_priority_changes() {
    let out = fresh(
        "const log = [], done = [], mine = new TaskController({ priority: 'background' }), other = new AbortController();
        let aborted = 0;
        const add = (name, options) => done.push(scheduler.postTask(() => {
            log.push(name);
            if (name === 'v2') { mine.setPriority('user-visible'); other.abort(); }
        }, options).catch(() => { aborted++; }));
        for (let i = 0; i < 400; i++) {
            if (i % 3 === 0) add('c' + i, { signal: mine.signal });
            else if (i % 3 === 1) add('a' + i, { signal: other.signal, priority: 'background' });
            else add('v' + i);
        }
        await Promise.all(done);
        const want = ['v2'];
        for (let i = 0; i < 400; i++) if (i % 3 !== 1 && i !== 2) want.push((i % 3 === 0 ? 'c' : 'v') + i);
        eq(log.join(), want.join());
        // Otra tanda con la misma senal, ya recorrida la primera.
        log.length = 0;
        for (let i = 0; i < 200; i++) add('d' + i, { signal: mine.signal });
        mine.setPriority('user-blocking');
        await Promise.all(done);
        eq(log.length, 200); eq(log[0], 'd0'); eq(log[199], 'd199');
        return aborted;",
    );
    assert_eq!(out, "133");
}

/// Todo, con el recolector en cada punto seguro: lo que guardan las colas, las senales y los
/// informes sigue vivo.
#[test]
fn it_all_survives_gc_stress() {
    let (mut w, shared) = window();
    w.runtime().set_gc_stress(true);
    let out = run(
        &mut w,
        &shared,
        "const log = [], c = new TaskController({ priority: 'background' });
        const m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; m.content = \"script-src 'unsafe-inline'\"; document.head.appendChild(m);
        const tasks = [scheduler.postTask(async () => { await scheduler.yield(); log.push('a'); }, { signal: c.signal }), scheduler.postTask(() => log.push('b'), { delay: 2 })];
        c.setPriority('user-blocking');
        for (const t of ['1', '2']) { try { eval(t); } catch (e) {} }
        await Promise.all(tasks);
        await Observable.from([1, 2, 3]).map(v => ({ v })).forEach(o => log.push(o.v));
        const o = new ReportingObserver(() => {}, { buffered: true }); o.observe();
        log.push(...o.takeRecords().map(r => r.body.blockedURL));
        return log.join();",
    );
    assert_eq!(out, "a,b,1,2,3,eval,eval");
}

/// Nada de esto se carga hasta que se usa.
#[test]
fn an_unused_window_runs_none_of_the_scripts() {
    let (mut w, shared) = window();
    run(&mut w, &shared, "setTimeout(() => {}, 0); document.body.click(); return 1;");
    let ran = w.deferred_ran();
    assert!(!ran.iter().any(|n| ["scheduler", "observable", "reporting"].contains(&n.as_str())), "{ran:?}");
    // Leer `scheduler` o `when` (al recorrer lo que hay) no es usarlos.
    run(&mut w, &shared, "Object.values(window); scheduler; document.when; return 1;");
    assert_eq!(w.deferred_ran(), ran);
    run(&mut w, &shared, "scheduler.postTask(() => {}); return 1;");
    assert!(w.deferred_ran().iter().any(|n| n == "scheduler"));
}

/// Espera a que `w.log` llegue a `len` avisos de un worker (que corre en su hilo).
fn worker_log(w: &mut Window, shared: &Shared, len: usize) -> String {
    let end = Instant::now() + Duration::from_secs(30);
    while js(w, "String(log.length)") != len.to_string() {
        w.run_tasks(100);
        assert!(Instant::now() < end, "{:?}", shared.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
    js(w, "log.join('|')")
}

#[test]
fn workers_have_the_scheduler_and_animation_frames() {
    let (mut w, shared) = window();
    js(
        &mut w,
        "self.log = [];
         const src = `
            const d = Object.getOwnPropertyDescriptor(self, 'requestAnimationFrame');
            postMessage([typeof scheduler, typeof TaskController, typeof ReportingObserver, typeof Observable, typeof self.when, typeof requestAnimationFrame, d.enumerable,
                typeof PerformanceServerTiming, typeof PerformanceTiming, typeof performance.timing, Object.keys(performance.toJSON())].join());
            const seen = [];
            const first = requestAnimationFrame(t => {
                seen.push(typeof t, t > 0);
                cancelAnimationFrame(later);
                requestAnimationFrame(u => { seen.push(u > t); postMessage(seen.join()); });
            });
            const later = requestAnimationFrame(() => seen.push('cancelado'));
            const msg = f => { try { f(); return 'ok'; } catch (e) { return e.message; } };
            postMessage([first, later, msg(() => requestAnimationFrame(1)), msg(() => cancelAnimationFrame.call({}, 1))].join(';'));
            scheduler.postTask(() => postMessage('tarea'), { priority: 'user-blocking' });
         `;
         self.wk = new Worker(URL.createObjectURL(new Blob([src])));
         wk.onmessage = e => log.push(e.data);
         'ok'",
    );
    // El reloj avanza para que lleguen los fotogramas.
    let end = Instant::now() + Duration::from_secs(30);
    while js(&mut w, "String(log.length)") != "4" {
        w.run_tasks(100);
        shared.now.set(shared.now.get() + 5.0);
        assert!(Instant::now() < end, "{:?} {}", shared.console.borrow(), js(&mut w, "log.join('|')"));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        worker_log(&mut w, &shared, 4),
        "object,function,function,function,function,function,true,function,undefined,undefined,timeOrigin\
         |1;2;Failed to execute 'requestAnimationFrame' on 'DedicatedWorkerGlobalScope': parameter 1 is not of type 'Function'.;Illegal invocation\
         |tarea|number,true,true"
    );
    // La ventana conserva el suyo.
    assert_eq!(js(&mut w, "typeof requestAnimationFrame + ' ' + String(requestAnimationFrame)"), "function function requestAnimationFrame() { [native code] }");
}

/// El guion de `requestAnimationFrame` de un worker se carga al usarlo: lo que la pagina del worker
/// haya cambiado antes no le afecta.
#[test]
fn los_fotogramas_del_worker_no_usan_nada_de_la_pagina() {
    // Las trampas de las pruebas del motor.
    let traps = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/common/traps.js")).unwrap();
    let (mut w, shared) = window();
    js(&mut w, &format!("self.traps = {traps:?}; 'ok'"));
    js(
        &mut w,
        "self.log = [];
         // Las trampas piden `window`; y `requestAnimationFrame` no se lee antes de ponerlas.
         const src = `
            spy(['requestAnimationFrame']);
            requestAnimationFrame(() => { on = false; postMessage('fotograma:' + seen.join(' ')); });
         `;
         self.wk = new Worker(URL.createObjectURL(new Blob(['const window = self;', traps, src])));
         wk.onmessage = e => log.push(e.data);
         'ok'",
    );
    let end = Instant::now() + Duration::from_secs(30);
    while js(&mut w, "String(log.length)") != "1" {
        w.run_tasks(100);
        shared.now.set(shared.now.get() + 5.0);
        assert!(Instant::now() < end, "{:?}", shared.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(js(&mut w, "log[0]"), "fotograma:");
}
