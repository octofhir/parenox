(ns demo.published-pliers
  (:require [dev.chrisodonnell.pliers :as pliers]))

(defn transform [n]
  (-> n
      (pliers/then> (fn [x] (+ x 2)))
      (pliers/tee> (fn [x] (prn [:seen x])))
      (* 3)))

(defn transform-last [n]
  (->> n
       (pliers/then>> (fn [x] (* 2 x)))
       (pliers/tee>> (fn [x] (prn [:tail x])))
       (- 43)))

(prn (transform 12))
(prn (transform-last 4))
(prn (pliers/then> (do (prn :input) 5) (fn [x] (inc x))))
(prn (pliers/tee> (do (prn :again) 6) (fn [x] (prn [:seen x]))))
(prn '(pliers/then> 100 inc))
