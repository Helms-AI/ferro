# Draw with the ray tracer

Build a larger program from the Ferro repository, and get a picture from it.

The program is one file of 1,314 lines. It follows light through glass and off metal, and uses only the library that comes with Ferro.

![Glass, chrome and gold balls on a marble floor at sunset.](/images/helios.avif)

## Draw it

[Install Ferro](install) first.

```sh
git clone --depth 1 --branch v0.6.0 https://github.com/Helms-AI/ferro.git && cd ferro
```

```sh
ferro build examples/helios_raytracer.ferro -o helios && ./helios
```

The program first draws in your terminal. It then saves a picture of 1600 by 1000 pixels at `/tmp/helios_ferro_1600x1000.bmp`.

On an Apple silicon Mac the whole run took 3.1 seconds and used every core. The program is 83 KB.

## Read the source

Open [helios_raytracer.ferro](https://github.com/Helms-AI/ferro/blob/v0.6.0/examples/helios_raytracer.ferro). Look for these parts:

- `service ToneMapper` turns light into colors. You can write another layer and swap it in. See [Services](services).
- `std.tasks.for_n_unordered` gives each core its own rows. See [Tasks](tasks).
- `provide { Arena }` marks the code that may use `Arena`. It does not free memory yet. See [Limits](limits).
