# rsm-devices

The browser side of the devices of the machine: which document may ask, what is running for whom and what
is sent to each renderer. No I/O and no processes: `rsm-host` says which pages are seen, asks the
interface for the permission and sends what this crate leaves in its outbox.

## Allowed dependencies
`rsm-protocol`, `rsm-sys` (the traits of the providers), `rsm-url`.

## Public interface
`location`: `allowed` (secure context, opaque origins, `Permissions-Policy`) and `Location` (the requests
of `navigator.geolocation` and the subscription to the provider); `gamepad`: `Gamepads` (which documents
want the game pads and what each one is told, and the thread that reads them while one of them is on screen);
`sensors`: `Sensing` (which documents read which motion sensor, how often, and the rounding of what is read);
`Devices`, all of that together, `Report`, what the provider threads say, and `Providers`, where the devices come
from. With the `pruebas` feature, `location::fake`, `gamepad::fake` and `sensors::fake`.

## Security invariants
- Nothing is asked of a provider before the permission, nor while no granted request is on screen.
- A document learns nothing about any pad until a button is pressed while it is on screen, and nothing while
  it is hidden.
- A renderer only reaches its own requests, by the page and document the browser knows it has.
- Sensors are read only while a page on screen wants them, rounded and at most 60 times a second.
- Requests are limited per page and in total.

## How to test
`cargo test -p rsm-devices`. No test ever asks the system for the real location, pads or sensors.
