(ns probe
  (:require [clojure.spec.alpha :as s]))

(s/def ::sample string?)
(s/def ::schema keyword?)
(s/def ::scope keyword?)
(s/def ::debug boolean?)
(s/def ::score number?)
(s/def ::registration
  (s/keys :req-un [::score] :opt-un [::sample ::schema ::scope ::debug]))

(defn register {:t/sig '[::registration :-> number?]} [entry]
  (:score entry))

(defn minimal {:t/sig '[:-> number?]} []
  (register {:score 42}))

(defn verbose {:t/sig '[:-> number?]} []
  (register {:score 42 :debug false}))
