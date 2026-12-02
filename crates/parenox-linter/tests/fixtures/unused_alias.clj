(ns sample.aliases
  (:require [lib.used :as used]
            [lib.idle :as idle]
            [lib.kw :as-alias kw]
            [lib.namespaced-map :as-alias m]
            [lib.discarded :as discarded]
            [lib.explicit-kw :as-alias explicit]
            [lib.quoted :as quoted]
            [lib.inside-macro :as inside]
            [lib.effects]))

(def result
  (let [used :local
        idle :also-local]
    [used idle (used/run) ::kw/id #::m{:id 1}]))

(def literal :explicit/id)
#_(discarded/run)
;; Not an occurrence: discarded/run
(def text "discarded/run")
(def template '[quoted/register])
(unknown-macro (inside/register))
