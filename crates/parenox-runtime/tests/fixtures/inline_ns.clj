(ns sample.inline)
(defn step [x & args] (inc x))

(ns sample.bare (:require sample.inline))
(prn (sample.inline/step 41))

(ns sample.inline (:require [sample.inline :as self] sample.bare))
(prn (self/step 1))

(ns sample.final (:require [sample.inline :as embedded] [sample.bare]))
(prn (embedded/step 0))
