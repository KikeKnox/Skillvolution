/// Spanish developer vocabulary and its English equivalents, so a Spanish prompt
/// finds the (English) skills that describe its task, and a Spanish word stops
/// prefix-matching unrelated English ("genera" -> "generation"). Entries are
/// `spanish=english+english`, keys folded the way `fold` leaves a token. Only words
/// that are not themselves common English are keys (no "red", "once", "come", "pie",
/// "sin", "cola", "media", "principal"); an entry with no translation ("cargo=")
/// marks an English word that `ES_INFLECTIONS` would otherwise read as Spanish
/// ("cargo" as a form of "carga"). Each translation fits `MAX_TERM_BYTES` once its
/// `+` become spaces, so a translated prompt still fits `search`'s query cap.
pub(super) const ES_EN: &str = "\
fallo=fail+failure falla=fail+failure fallar=fail errores=error roto=broken+break \
romper=break+broken rompe=break+broken caida=crash caido=crash colgado=hang+stuck \
colgar=hang cuelga=hang cuelgue=hang atascado=stuck+hang atascar=stuck \
congelado=freeze+frozen congelar=freeze bloqueo=lock+block bloquear=lock+block \
interbloqueo=deadlock lento=slow lentitud=slow rendimiento=performance fuga=leak \
aviso=warning advertencia=warning excepcion=exception traza=trace depurar=debug \
depuracion=debug arreglar=fix corregir=fix solucionar=fix reparar=fix+repair \
solucion=solution+fix problema=problem reintento=retry reintentar=retry \
agotado=timeout+exhausted caducado=expired+expire caducar=expire expirar=expire \
perder=lost+lose pierde=lost+lose perdido=lost faltar=missing falta=missing \
vacio=empty duplicado=duplicate desbordamiento=overflow caracter=character \
caracteres=character codificacion=encoding permiso=permission denegado=denied \
acceso=access inaccesible=unreachable inestable=flaky+unstable \
intermitente=intermittent+flaky aleatorio=random esperado=expected \
inesperado=unexpected desconocido=unknown invalido=invalid valido=valid \
incorrecto=wrong+incorrect erroneo=wrong equivocado=wrong nulo=null \
indefinido=undefined obsoleto=stale+obsolete desactualizado=stale+outdated viejo=old \
antiguo=old+legacy muerto=dead morir=die+dead muere=die+dead murio=die+dead \
vivo=alive huerfano=orphan senal=signal abortar=abort terminar=exit+finish \
salir=exit salida=output+exit entrada=input+entry despliegue=deploy+deployment \
desplegar=deploy+deployment despliega=deploy+deployment contenedor=container \
imagen=image servidor=server servicio=service redes=network puerto=port nodo=node \
maquina=machine nube=cloud almacenamiento=storage disco=disk memoria=memory \
registro=log+registry bitacora=log configuracion=config+configure+configuration \
configurar=config+configure+configuration entorno=environment+env clave=key \
contrasena=password secreto=secret certificado=certificate+cert \
cifrado=encryption+encrypt cifrar=encrypt firma=signature+sign firmar=sign \
usuario=user cuenta=account sesion=session autenticacion=auth+authentication \
peticion=request solicitud=request respuesta=response cabecera=header \
encabezado=header+heading enlace=link pagina=page navegador=browser \
descargar=download descarga=download subir=upload+push subida=upload \
bajar=download+pull carga=load cargar=load archivo=file fichero=file \
carpeta=folder+directory directorio=directory ruta=path+route copia=copy+backup \
respaldo=backup restaurar=restore borrar=delete+remove eliminar=delete+remove \
crear=create generar=generate instalar=install instalacion=install+installation \
desinstalar=uninstall actualizar=update+upgrade actualizacion=update+upgrade \
versiones=version dependencia=dependency paquete=package libreria=library \
biblioteca=library compilar=build+compile compilacion=build+compile \
compilador=compiler enlazador=linker enlazar=link ejecutar=run+execute \
ejecucion=run+execution ejecutable=executable+binary lanzar=launch+run \
arrancar=start+startup+boot arranque=startup+boot iniciar=start+init \
inicio=start+startup reiniciar=restart reinicio=restart parar=stop detener=stop \
detiene=stop apagar=shutdown+stop matar=kill proceso=process subproceso=subprocess \
hilo=thread tarea=task+job trabajo=job+work programado=scheduled datos=data+database \
tabla=table consulta=query indice=index esquema=schema migracion=migration \
transaccion=transaction fila=row columna=column celda=cell hoja=sheet+spreadsheet \
formato=format estilo=style fuente=font+source titulo=title+heading \
documento=document plantilla=template relleno=fill+padding rellenar=fill llenar=fill \
lleno=full ancho=width margen=margin fondo=background negrita=bold \
grafico=chart+graph ventana=window boton=button pantalla=screen escritorio=desktop \
aplicacion=app+application interfaz=interface teclado=keyboard atajo=shortcut \
complemento=plugin+extension rama=branch fusionar=merge historial=history \
reescribir=rewrite reescritura=rewrite repositorio=repo+repository clonar=clone \
etiqueta=tag+label cambio=change conflicto=conflict empujar=push sincronizar=sync \
remoto=remote revertir=revert deshacer=undo forzar=force publicar=publish+release \
lanzamiento=release+launch prueba=test probar=test unitaria=unit \
integracion=integration cobertura=coverage simular=mock+simulate simulacro=mock \
funcion=function metodo=method clase=class objeto=object tipo=type \
cadena=string+chain bucle=loop condicion=condition condicional=conditional \
valor=value parametro=parameter+param argumento=argument+arg devolver=return \
devuelve=return llamar=call llamada=call importar=import exportar=export codigo=code \
comentario=comment documentacion=docs+documentation analizar=parse+analyze \
validar=validate+validation validacion=validation+validate comprobar=check+verify \
verificar=verify+check verificacion=verify+verification comparar=compare \
buscar=search+find busqueda=search reemplazar=replace ordenar=sort \
filtrar=filter+leak filtro=filter convertir=convert serializar=serialize \
formulario=form consola=console comando=command linea=line hijo=child padre=parent \
tuberia=pipe+pipeline enviar=send envio=send recibir=receive mensaje=message \
correo=email+mail notificacion=notification evento=event gancho=hook \
disparador=trigger agente=agent subagente=subagent paralelo=parallel \
concurrencia=concurrency+concurrent simultaneo=concurrent esperar=wait espera=wait \
limite=limit rango=range bloque=block contrato=contract proveedor=provider \
balanceador=balancer inverso=reverse dominio=domain cuota=quota tasa=rate \
rastrear=crawl+scrape+trace extraer=extract+scrape sitio=site+website \
monitorizar=monitor+monitoring monitoreo=monitoring+monitor alerta=alert \
salud=health metrica=metric+metrics latencia=latency escalar=scale espejo=mirror \
limpiar=clean+cleanup limpieza=cleanup+clean purgar=purge reconstruir=rebuild \
recrear=recreate reproducir=reproduce produccion=production+prod \
desarrollo=development+dev sistema=system operativo=operating nucleo=kernel+core \
controlador=driver+controller tarjeta=card grafica=graphics+gpu \
procesador=processor+cpu plataforma=platform multiplataforma=cross+platform \
cruzada=cross estatico=static dinamico=dynamic binario=binary \
distribuir=distribute+distribution distribucion=distribution \
empaquetar=package+packaging portatil=portable+laptop instalador=installer \
demonio=daemon espacio=space inundar=flood infinito=infinite+forever \
envoltorio=wrapper vigilar=watch observar=watch+observe mostrar=show+display \
imprimir=print leer=read lectura=read escribir=write escritura=write \
guardar=save+store abrir=open cerrar=close conectar=connect+connection \
conexion=connection+connect desconectar=disconnect alcanzar=reach acceder=access \
ignorar=ignore omitir=skip+omit saltar=skip asincrono=async+asynchronous \
promesa=promise traducir=translate+translation traduccion=translation+translate \
idioma=language+locale lenguaje=language fecha=date hora=hour+time horaria=timezone \
numero=number entero=integer mayusculas=uppercase minusculas=lowercase \
propietario=owner grupo=group rol=role politica=policy regla=rule seguridad=security \
vulnerabilidad=vulnerability ocultar=hide credencial=credential+credentials \
huella=fingerprint comprimir=compress descomprimir=decompress+extract \
dividir=split+chunk trocear=chunk+split fragmento=chunk+fragment trozo=chunk \
paginacion=pagination lote=batch flujo=stream+flow renderizar=render \
dibujar=draw+render desplazar=scroll arrastrar=drag pestana=tab oscuro=dark \
tema=theme diseno=design+layout maquetacion=layout componente=component \
estado=state+status propiedad=property atributo=attribute enrutador=router \
manejador=handler intermediario=proxy escuchar=listen vincular=bind+link \
asignar=assign+allocate liberar=release+free volcado=dump compartir=share+shared \
compartido=shared montar=mount volumen=volume simbolico=symlink+symbolic \
heredado=legacy+inherited orquestador=orchestrator+orchestration \
orquestar=orchestrate orquestacion=orchestration modelo=model entrenar=train \
evaluar=evaluate+eval medir=measure puntuacion=score clasificar=classify+rank \
indexar=index sugerencia=suggestion habilidad=skill boveda=vault herramienta=tool \
marco=framework+frame requisito=requirement ajuste=setting+settings opcion=option \
bandera=flag predeterminado=default anidado=nested recursivo=recursive \
seguimiento=tracking+trace pila=stack puntero=pointer referencia=reference \
prestamo=borrow estructura=struct+structure cierre=closure+close iterador=iterator \
sobrescribir=overwrite+override anular=override+cancel heredar=inherit \
comprimido=compressed cuello=bottleneck botella=bottleneck pare=stop funcionar=work \
paso=step cargo= reproduce= divide=";

/// Spanish endings `translate` strips to find an inflected word's `ES_EN` entry, as
/// (ending, replacement) pairs tried in order: verb forms back to the infinitive
/// ("fallan" -> "fallar", "reiniciando" -> "reiniciar"), plurals back to the
/// singular ("contenedores" -> "contenedor", "pruebas" -> "prueba"), and feminine
/// back to masculine ("vieja" -> "viejo"). Never applied to a word without an entry,
/// and the stem must keep 3+ characters. Plurals only strip `as`/`os`/`es` and verbs
/// only restore `ar`/`er`/`ir`, so English words ("files", "fallen", "compile") don't
/// land on Spanish entries.
pub(super) const ES_INFLECTIONS: [(&str, &str); 36] = [
    ("iendo", "er"),
    ("iendo", "ir"),
    ("ieron", "er"),
    ("ieron", "ir"),
    ("ando", "ar"),
    ("aron", "ar"),
    ("amos", "ar"),
    ("emos", "er"),
    ("imos", "ir"),
    ("ados", "ar"),
    ("adas", "ar"),
    ("idos", "er"),
    ("idos", "ir"),
    ("idas", "er"),
    ("idas", "ir"),
    ("ado", "ar"),
    ("ada", "ar"),
    ("ido", "er"),
    ("ido", "ir"),
    ("ida", "er"),
    ("ida", "ir"),
    ("an", "ar"),
    ("en", "er"),
    ("en", "ir"),
    ("as", "a"),
    ("os", "o"),
    ("as", "o"),
    ("es", "e"),
    ("es", ""),
    ("a", "ar"),
    ("a", "o"),
    ("e", "er"),
    ("e", "ir"),
    ("o", "ar"),
    ("o", "er"),
    ("o", "ir"),
];

/// The English translations of the folded Spanish `word`, from its `ES_EN` entry or,
/// failing that, the entry of the first form `ES_INFLECTIONS` reduces it to. `None`
/// for a word with no entry (English, a name, untranslated Spanish) or an entry
/// without a translation.
pub(super) fn translate(word: &str) -> Option<Vec<&'static str>> {
    let entry = |key: &str| {
        ES_EN
            .split_whitespace()
            .find_map(|entry| entry.split_once('=').filter(|(es, _)| *es == key))
            .map(|(_, en)| en)
    };
    let english = entry(word).or_else(|| {
        ES_INFLECTIONS.iter().find_map(|(ending, replacement)| {
            let stem = word.strip_suffix(ending)?;
            (stem.chars().count() >= 3)
                .then(|| entry(&format!("{stem}{replacement}")))
                .flatten()
        })
    })?;
    (!english.is_empty()).then(|| english.split('+').collect())
}
