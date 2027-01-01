# A search box that runs code

In the [web GUI](web.md#search-for-hosts), you can search your hosts like this:

```text
os.family == "redhat" && memory.total_bytes > 32000000000
```

That is not a search term. It is a program, and the server runs it, once for each host. Anybody with an account can type one in, also somebody who may only look.

Letting strangers run code on your server sounds like a bad idea. Here is how it became a good one.

## A language that can't do much

With Lua already in the house, we could have used that. But Lua has `while true do end`.

[CEL](https://cel.dev) was made for exactly this. It can compare, calculate, and look through a list. It has no loops, no functions of your own, and no way to a file, the network or the database. Each expression
comes to an end.

But "comes to an end" is a promise by a mathematician. It does not say when.

## Three ways to bring it down

The first way is to take a lot of time. If somebody puts lists inside each other, each level multiplies the work:

```text
[1,1,1, ... 40 times].all(a, [1,1,1, ...].all(b, [1,1,1, ...].all(c, ... )))
```

Seven levels of 40 are 160 billion steps. It ends, but not today. So there is a clock: after 3 seconds for all hosts together, the evaluation is stopped. Each account gets one search at a time, and there are only two at once for everybody. Whoever types
something silly waits for themselves.

The second way is depth. A program that reads brackets mostly calls itself for each one that opens. Enough of them, and it has no stack left. For a program in Rust, that is not an error that you can catch. The process is gone, with the web GUI and the
connections of all hosts. So an expression has at most 1000 characters and 30 brackets in each other, and is read in a thread that has far more stack than that can use.

The third way is memory, and this is the one that we missed at first. Look at this expression:

```text
["xxxxxxxxxxxxxxxx"].map(a, a + a).map(a, a + a).map(a, a + a) ...
```

It starts with 16 letters. Each `map` doubles them. After 27, it is 2 GB. The whole expression has about 400 characters, and is done long before the 3 seconds are up. No limit that we had so far would have noticed.

## Don't measure, forbid

One could count the memory. We looked for something simpler, and asked: what does somebody who searches for hosts need? They need to compare, and to look whether a list has something in it. They never need to **make** a longer text or a new list.

So before an expression runs, a function of 50 lines walks through it, and refuses everything that can grow:

```rust
// server/src/web/find.rs
            // `exists_one` counts with it.
            if call.func_name == operators::ADD && !call.args.iter().any(is_number) {
                return Err("+ is only for numbers here");
            }
```

`+` is for numbers, `map` and `filter` are gone, and `exists` only looks through facts, or through a list that you wrote out yourself. After that, no value in an expression can be larger than one that was there at the start. There is nothing left to measure.

Every trick on this page is in a test now, with a few more. Those with memory have to get a friendly answer in less than a second:

```text
map and filter do not work here; use exists or all
```

## The box itself

One last thing. While you type, the browser does the simple searches alone, and asks the server only for expressions. So there are two programs that search by name, one in JavaScript and one in Rust, and they have to agree: in the
menu "Actions", you can run a command on every host in the list. A search that is a little too generous would be a command on the wrong machine.

So the rule is strict, without any guesses: `web1` finds `web12`, and not `web21`. And one test gives the same searches to both programs, and compares the lists.

## Where to look in the code

| File | What is there |
|---|---|
| `server/src/web/find.rs` | The limits, and `refuse_growth` |
| `server/src/web/hosts.js` | The search box |
| `server/tests/e2e/find.rs` | Every trick, and the comparison of the two |
