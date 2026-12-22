# url

**Resumen:** URL Standard completo, IDNA, orígenes y sitios (Public Suffix List).

Conformidad medida con los datos de web-platform-tests: urltestdata 987/987, setters 284/284,
toascii 87/87, IdnaTestV2 2675/2675.

La consulta en la codificación del documento (`Url::parse_with_base_encoded`) y los formularios
(`form_urlencoded::serialize_encoded`) reciben el codificador de `rsm-encoding`.

La PSL distingue las secciones ICANN y PRIVATE (las reglas PRIVATE llevan ` p` en
`data/public_suffix_list.txt`, generado por `tools/gen_tables.py` del mismo commit de la lista):
`psl::is_icann_suffix` cuenta solo la seccion ICANN y la regla implicita, como Chrome para los
comodines de los certificados; el dominio registrable (cookies, sitio) sigue con la lista entera.
