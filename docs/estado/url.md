# url

**Resumen:** URL Standard completo, IDNA, orígenes y sitios (Public Suffix List).

Conformidad medida con los datos de web-platform-tests: urltestdata 987/987, setters 284/284,
toascii 87/87, IdnaTestV2 2675/2675.

La consulta en la codificación del documento (`Url::parse_with_base_encoded`) y los formularios
(`form_urlencoded::serialize_encoded`) reciben el codificador de `rsm-encoding`.
