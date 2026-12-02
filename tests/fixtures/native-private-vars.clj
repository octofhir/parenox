(ns portable.private-client
  (:require [portable.private-lib :as lib]))

(defn previously-compiled []
  (let [via-alias lib/live
        via-qualified portable.private-lib/live]
    [(lib/live 1) (portable.private-lib/live 2)
     (via-alias 3) (via-qualified 4)]))

(prn [:public (previously-compiled)])
(prn [:compiled-internal (lib/from-inside)])

(ns portable.private-lib)

(prn [:internal (hidden 1) (portable.private-lib/hidden 2)
      (= hidden portable.private-lib/hidden)])
(defn- live [x] (+ x 20))
(clojure.core/defn- publish-with-def [] :private)
(defn- publish-with-defn [] :private)

(ns portable.private-client)

(prn [:late-read (previously-compiled)])

(ns portable.private-lib)

(def publish-with-def :republished-value)
(defn publish-with-defn [] :republished-function)
(defn live [x] (+ x 30))

(ns portable.private-client)

(prn [:republished lib/publish-with-def (lib/publish-with-defn)])
(prn [:public-again (previously-compiled) (lib/live 5)])
