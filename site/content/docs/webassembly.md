# Run in a browser

Compile a Ferro function to WebAssembly and call it from a web page.

The heat on the front page works this way. Its whole module is 375 bytes.

## 1. Write the function

Use numbers and lists of `f64`. Code for `wasm32` cannot print or open files.

```ferro
namespace brighten;

pub fn brighten(mut cells: [f64], by: f64) {
    let i: u64 = 0u64
    while i < cells.len() {
        cells[i] = cells[i] * by
        i += 1u64
    }
}

test "each cell changes" {
    let cells: Vec<f64> = [1.0, 2.0]
    brighten(mut cells, 1.5)
    assert cells[1] == 3.0
}
```

## 2. Compile it

```sh
ferro build --target wasm32 brighten.ferro -o brighten.o
```

## 3. Give it a list of exports

Ferro makes an object file, and a browser needs a module that names its functions. This site has a small script for that, for functions that stand alone:

```sh
node link.mjs brighten.o brighten.wasm brighten
```

Get [link.mjs](/link.mjs). For larger programs, use a WebAssembly linker such as `wasm-ld`.

## 4. Call it

The page owns the memory. A list that the function only reads is two arguments: where it starts, and how many items it has. A `mut` list is one argument: the address of a record that holds the start, the length and the capacity.

```js
const memory = new WebAssembly.Memory({ initial: 2 });
const { instance } = await WebAssembly.instantiateStreaming(
  fetch('/brighten.wasm'),
  { env: { __linear_memory: memory } },
);

const cells = new Float64Array(memory.buffer, 65536, 2);
cells.set([1, 2]);

const list = new DataView(memory.buffer, 1024);
list.setUint32(0, 65536, true);
list.setBigInt64(8, 2n, true);
list.setBigInt64(16, 2n, true);

instance.exports.brighten(1024, 1.5);
```

This layout is what version 0.6.0 makes. It is not a promise about later versions.
