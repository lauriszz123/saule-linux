/*
 * Web's scriptlets: what a blocker's `site##+js(name, args…)` does on
 * that site's pages, run before the page's own scripts (webprocess.c),
 * named and taking their arguments as uBlock Origin's do (scriptlets.rs
 * says which). One function of the calls to make, given
 * `[["set-constant", "adBlock", "false"], …]`.
 *
 * A pattern argument is a regular expression where it is written
 * `/…/flags`, else text found anywhere; "" matches everything. A leading
 * "!" where a scriptlet takes it: everything but.
 */
(function (calls) {
    'use strict';
    const win = window;
    const doc = document;
    const define = Object.defineProperty;
    const describe = Object.getOwnPropertyDescriptor;
    const toText = Function.prototype.toString;
    const RegExpOf = RegExp;

    function pattern(text) {
        if (text === undefined || text === '')
            return /^/;
        const match = /^\/(.+)\/([gimsu]*)$/.exec(text);
        if (match) {
            try {
                return new RegExpOf(match[1], match[2]);
            } catch (e) {
                return /^\b$/;
            }
        }
        return new RegExpOf(String(text).replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
    }

    // A pattern that may start with "!": whether `text` passes it.
    function tester(text) {
        const not = typeof text === 'string' && text.startsWith('!');
        const re = pattern(not ? text.slice(1) : text);
        return value => re.test(String(value)) !== not;
    }

    function stringOf(value) {
        try {
            return typeof value === 'function' ? toText.call(value) : String(value);
        } catch (e) {
            return '';
        }
    }

    function valueOf(text) {
        const values = {
            undefined: undefined, false: false, true: true, null: null,
            '': '', noopFunc: function () {}, trueFunc: () => true, falseFunc: () => false,
            emptyObj: {}, emptyArr: [], emptyStr: '', yes: 'yes', no: 'no',
            noopPromiseResolve: () => Promise.resolve(), noopPromiseReject: () => Promise.reject(),
        };
        if (Object.prototype.hasOwnProperty.call(values, text))
            return values[text];
        if (/^-?\d+(\.\d+)?$/.test(text))
            return Number(text);
        if (/^'.*'$/.test(text))
            return text.slice(1, -1);
        return undefined;
    }

    // `chain` ("a.b.c") on `owner`, with `trap` set on its last link:
    // links not there yet are waited for, as they are given.
    function onChain(owner, chain, trap) {
        const dot = chain.indexOf('.');
        const name = dot < 0 ? chain : chain.slice(0, dot);
        if (dot < 0) {
            trap(owner, name);
            return;
        }
        const rest = chain.slice(dot + 1);
        const value = owner[name];
        if (value instanceof Object || (typeof value === 'object' && value !== null)) {
            onChain(value, rest, trap);
            return;
        }
        const was = describe(owner, name);
        if (was && was.configurable === false)
            return;
        let held = value;
        try {
            define(owner, name, {
                configurable: true,
                get() { return held; },
                set(next) {
                    held = next;
                    if (next instanceof Object)
                        onChain(next, rest, trap);
                },
            });
        } catch (e) {
        }
    }

    // The error a scriptlet stops a script with, kept from the page's
    // error handlers.
    const magic = 'SauleWeb' + Math.random().toString(36).slice(2);
    let quieted = false;
    function stop() {
        if (!quieted) {
            quieted = true;
            const before = win.onerror;
            win.onerror = function (message, ...rest) {
                if (typeof message === 'string' && message.includes(magic))
                    return true;
                return before instanceof Function ? before.call(this, message, ...rest) : false;
            };
            win.addEventListener('error', event => {
                if (String(event.message).includes(magic))
                    event.preventDefault();
            }, true);
        }
        return new ReferenceError(magic);
    }

    // When the page's script running now is one `test` takes.
    function runningScript(test) {
        const script = doc.currentScript;
        if (!(script instanceof HTMLScriptElement))
            return false;
        return test(script.src ? script.src : script.textContent);
    }

    function wrap(owner, name, around) {
        const original = owner[name];
        if (typeof original !== 'function')
            return;
        const wrapped = around(original);
        try {
            define(wrapped, 'toString', { value: () => toText.call(original), configurable: true });
        } catch (e) {
        }
        owner[name] = wrapped;
    }

    // Whether a number of milliseconds passes `delay` ("" any, "!N" all
    // but N, "N" only N).
    function delayIs(delay, wanted) {
        if (wanted === undefined || wanted === '')
            return true;
        const not = wanted.startsWith('!');
        const n = Number(not ? wanted.slice(1) : wanted);
        return (Number(delay) === n) !== not;
    }

    // Whether a request (its address, and what it asks for) is one
    // `props` names: "" any; else space-separated `key:value` (url,
    // method, …) or a pattern of the address.
    function requestIs(props, details) {
        if (props === undefined || props === '' || props === '*')
            return true;
        for (const part of props.split(/\s+/)) {
            const colon = part.indexOf(':');
            const key = colon > 0 && !/^https?$/.test(part.slice(0, colon)) ? part.slice(0, colon) : 'url';
            const value = key === 'url' && colon <= 0 ? part : part.slice(colon + 1);
            if (!pattern(value).test(String(details[key] ?? '')))
                return false;
        }
        return true;
    }

    const scriptlets = {
        'set-constant'(chain, text) {
            const value = valueOf(text);
            if (text === undefined || (value === undefined && text !== 'undefined'))
                return;
            onChain(win, chain, (owner, name) => {
                const was = describe(owner, name);
                if (was && was.configurable === false)
                    return;
                define(owner, name, { configurable: false, get: () => value, set() {} });
            });
        },
        'abort-on-property-read'(chain) {
            onChain(win, chain, (owner, name) => {
                define(owner, name, { configurable: true, get() { throw stop(); }, set() {} });
            });
        },
        'abort-on-property-write'(chain) {
            onChain(win, chain, (owner, name) => {
                define(owner, name, { configurable: true, get: () => undefined, set() { throw stop(); } });
            });
        },
        'abort-current-script'(chain, needle, context) {
            const test = tester(needle);
            const inContext = tester(context);
            onChain(win, chain, (owner, name) => {
                let value = owner[name];
                const was = describe(owner, name);
                if (was && was.configurable === false)
                    return;
                const check = () => {
                    if (runningScript(text => test(text) && inContext(text)))
                        throw stop();
                };
                define(owner, name, {
                    configurable: true,
                    get() { check(); return value; },
                    set(next) { check(); value = next; },
                });
            });
        },
        'abort-on-stack-trace'(chain, needle) {
            const test = tester(needle);
            onChain(win, chain, (owner, name) => {
                let value = owner[name];
                const check = () => {
                    if (test(new Error().stack || ''))
                        throw stop();
                };
                define(owner, name, {
                    configurable: true,
                    get() { check(); return value; },
                    set(next) { check(); value = next; },
                });
            });
        },
        'remove-node-text'(nodeName, needle) {
            const name = String(nodeName || '').toLowerCase();
            const test = tester(needle);
            const look = node => {
                if (node.nodeName.toLowerCase() === name && test(node.textContent))
                    node.textContent = '';
            };
            const all = () => {
                const walker = doc.createTreeWalker(doc.documentElement || doc, NodeFilter.SHOW_ALL);
                for (let node = walker.currentNode; node; node = walker.nextNode())
                    look(node);
            };
            new MutationObserver(records => {
                for (const record of records)
                    for (const node of record.addedNodes)
                        look(node);
            }).observe(doc, { childList: true, subtree: true });
            if (doc.readyState !== 'loading')
                all();
        },
        'no-window-open-if'(needle) {
            const test = tester(needle);
            wrap(win, 'open', open => function (address, ...rest) {
                if (!test(address === undefined ? '' : address))
                    return open.call(this, address, ...rest);
                // A window that is not: a page that looks for the one
                // it opened finds one.
                const fake = {
                    closed: false, opener: win, name: rest[0] || '', location: { href: String(address || ''), replace() {}, assign() {} },
                    document: { write() {}, writeln() {}, close() {} },
                    close() { fake.closed = true; }, focus() {}, blur() {}, postMessage() {},
                };
                return fake;
            });
        },
        'no-setTimeout-if'(needle, delay) {
            const test = tester(needle);
            wrap(win, 'setTimeout', original => function (callback, wait, ...rest) {
                if (test(stringOf(callback)) && delayIs(wait, delay))
                    callback = function () {};
                return original.call(this, callback, wait, ...rest);
            });
        },
        'no-setInterval-if'(needle, delay) {
            const test = tester(needle);
            wrap(win, 'setInterval', original => function (callback, wait, ...rest) {
                if (test(stringOf(callback)) && delayIs(wait, delay))
                    callback = function () {};
                return original.call(this, callback, wait, ...rest);
            });
        },
        'nano-setInterval-booster'(needle, delay, boost) {
            const test = pattern(needle === '*' ? '' : needle);
            const wanted = delay === undefined || delay === '' ? 1000 : Number(delay);
            const by = Math.min(Math.max(Number(boost) || 0.05, 0.001), 50);
            wrap(win, 'setInterval', original => function (callback, wait, ...rest) {
                if (test.test(stringOf(callback)) && (delay === '*' || Number(wait) === wanted))
                    wait = Number(wait) * by;
                return original.call(this, callback, wait, ...rest);
            });
        },
        'nano-setTimeout-booster'(needle, delay, boost) {
            const test = pattern(needle === '*' ? '' : needle);
            const wanted = delay === undefined || delay === '' ? 1000 : Number(delay);
            const by = Math.min(Math.max(Number(boost) || 0.05, 0.001), 50);
            wrap(win, 'setTimeout', original => function (callback, wait, ...rest) {
                if (test.test(stringOf(callback)) && (delay === '*' || Number(wait) === wanted))
                    wait = Number(wait) * by;
                return original.call(this, callback, wait, ...rest);
            });
        },
        'addEventListener-defuser'(type, needle) {
            const isType = tester(type);
            const test = tester(needle);
            const target = win.EventTarget && win.EventTarget.prototype;
            if (!target)
                return;
            wrap(target, 'addEventListener', original => function (kind, handler, ...rest) {
                if (isType(kind) && test(stringOf(handler)))
                    return undefined;
                return original.call(this, kind, handler, ...rest);
            });
        },
        'no-fetch-if'(props) {
            if (typeof win.fetch !== 'function')
                return;
            wrap(win, 'fetch', original => function (resource, options, ...rest) {
                const url = resource instanceof Request ? resource.url : String(resource);
                const details = Object.assign({ url, method: 'GET' }, options || {});
                if (resource instanceof Request)
                    details.method = resource.method;
                if (!requestIs(props, details))
                    return original.call(this, resource, options, ...rest);
                return Promise.resolve(new Response('', { status: 200, statusText: 'OK' }));
            });
        },
        'no-xhr-if'(props) {
            const proto = win.XMLHttpRequest && win.XMLHttpRequest.prototype;
            if (!proto)
                return;
            const quiet = new WeakSet();
            wrap(proto, 'open', original => function (method, url, ...rest) {
                if (requestIs(props, { url: String(url), method: String(method) }))
                    quiet.add(this);
                return original.call(this, method, url, ...rest);
            });
            wrap(proto, 'send', original => function (...args) {
                if (!quiet.has(this))
                    return original.apply(this, args);
                const request = this;
                for (const [name, value] of [['readyState', 4], ['status', 200], ['statusText', 'OK'], ['response', ''], ['responseText', '']])
                    define(request, name, { configurable: true, value });
                setTimeout(() => {
                    for (const kind of ['readystatechange', 'load', 'loadend'])
                        request.dispatchEvent(new Event(kind));
                }, 1);
            });
        },
        'noeval-if'(needle) {
            const test = tester(needle);
            wrap(win, 'eval', original => function (text) {
                if (test(text))
                    return undefined;
                return original.call(win, text);
            });
        },
        'noeval'() {
            wrap(win, 'eval', () => function () { return undefined; });
        },
        'remove-attr'(names, selector, behaviour) {
            const attributes = String(names || '').split(/\s*\|\s*/).filter(Boolean);
            if (attributes.length === 0)
                return;
            const chosen = selector || attributes.map(a => `[${a}]`).join(',');
            const clean = () => {
                let nodes = [];
                try {
                    nodes = doc.querySelectorAll(chosen);
                } catch (e) {
                    return;
                }
                for (const node of nodes)
                    for (const attribute of attributes)
                        node.removeAttribute(attribute);
            };
            const start = () => {
                clean();
                let waiting = false;
                new MutationObserver(() => {
                    if (!waiting) {
                        waiting = true;
                        setTimeout(() => { waiting = false; clean(); }, 50);
                    }
                }).observe(doc, { childList: true, subtree: true, attributes: true, attributeFilter: attributes });
            };
            if (behaviour === 'complete' && doc.readyState !== 'complete')
                win.addEventListener('load', start, { once: true });
            else if (doc.readyState === 'loading')
                doc.addEventListener('DOMContentLoaded', start, { once: true });
            else
                start();
        },
        'json-prune'(remove, required) {
            const removing = String(remove || '').split(/\s+/).filter(Boolean);
            const needing = String(required || '').split(/\s+/).filter(Boolean);
            const at = (value, path, act) => {
                const dot = path.indexOf('.');
                const key = dot < 0 ? path : path.slice(0, dot);
                if (value === null || typeof value !== 'object')
                    return false;
                const keys = key === '[]' || key === '*' ? Object.keys(value) : [key];
                let found = false;
                for (const k of keys) {
                    if (!(k in value))
                        continue;
                    if (dot < 0) {
                        found = true;
                        if (act)
                            delete value[k];
                    } else if (at(value[k], path.slice(dot + 1), act)) {
                        found = true;
                    }
                }
                return found;
            };
            wrap(JSON, 'parse', original => function (...args) {
                const value = original.apply(this, args);
                if (removing.length === 0 || !needing.every(path => at(value, path, false)))
                    return value;
                for (const path of removing)
                    at(value, path, true);
                return value;
            });
        },
    };

    for (const [name, ...args] of calls) {
        const run = scriptlets[name];
        if (run) {
            try {
                run(...args);
            } catch (e) {
            }
        }
    }
})
