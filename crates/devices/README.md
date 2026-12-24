# rsm-devices

The browser side of the devices of the machine: which document may ask, what is running for whom and what
is sent to each renderer. No I/O and no processes: `rsm-host` says which pages are seen, asks the
interface for the permission and sends what this crate leaves in its outbox.

## Allowed dependencies
`rsm-protocol`, `rsm-sys` (the traits of the providers), `rsm-url`.

## Public interface
`location`: `allowed` (secure context, opaque origins, `Permissions-Policy`) and `Location` (the requests
of `navigator.geolocation` and the subscription to the provider). With the `pruebas` feature,
`location::fake`.

## Security invariants
- Nothing is asked of a provider before the permission, nor while no granted request is on screen.
- A renderer only reaches its own requests, by the page and document the browser knows it has.
- Requests are limited per page and in total.

## How to test
`cargo test -p rsm-devices`. No test ever asks the system for the real location.
